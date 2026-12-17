//! Agent process: reads NDJSON requests from a stdin reader thread, runs the native
//! turn loop against an OpenAI-compatible endpoint, emits NDJSON events on stdout,
//! and exits cleanly on `Shutdown`. `Cancel` does not travel through the request
//! channel: it raises a shared flag the streaming reader re-checks between socket
//! reads, so a stalled turn can be abandoned while stdin keeps being served.
//!
//! Every emitted event is also mirrored, in the same order, as one NDJSON line per
//! line to `.pi/sessions/<session-id>/events.ndjson` under the workspace root.
//!
//! Destructive tools (`write`, `exec`) are gated per call: the turn emits an
//! `ApprovalRequest` and blocks until a matching `ApprovalResponse` arrives on the
//! approval channel, so a call runs only when the GUI answers that it is allowed.
//! A missing or mismatched answer denies it and the model is told "denied by user".
//!
//! A launch resumes the most recent session directory instead of minting a new one:
//! its recorded lines are replayed back into the conversation history before the
//! first turn, so relaunching in the same workspace continues the prior chat.
//! `NewSession` switches sessions inside one launch: the current log is closed, a
//! fresh `.pi/sessions/<id>` directory is minted and appended to, the conversation
//! history is dropped so the next turn re-seeds the system prompt, and the launch
//! answers with `SessionStarted`.
//! `OpenSession` switches back to a recorded session instead: the launch closes the log it
//! was appending to, re-opens `.pi/sessions/<session-id>/events.ndjson`, replays its lines
//! into the conversation history, and answers with `SessionStarted` again.
//!
//! A launch resolves its provider settings once, from `.pi/settings.json` under the
//! workspace root with `AGENT_BASE_URL`/`AGENT_MODEL`/`AGENT_API_KEY` behind every field,
//! drives every turn with them, and reports the endpoint and model it settled on as one
//! `Config` event before the first turn. The API key stays off the wire. `SetSettings` saves a
//! new endpoint and model into that settings file, resolves again, and echoes the same `Config`
//! event, so the turns after it drive the provider just saved.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

mod context;
mod direction;

mod http;
mod llm;
mod tools;
mod settings;
mod turn;
mod terminal;
mod git;

use crate::http::HttpError;
use llm::{ChatClient, ToolCall};
use tools::ToolRegistry;
use protocol::{Event, Request, WorktreeChange};
use serde_json::{json, Value};
fn main() {
    let mut stdout = io::stdout();
    let mut next_turn_id: u64 = 1;
    // Accumulated conversation history for the whole session: every turn's
    // user prompts, assistant replies, tool calls, and tool results stay in it
    // so later chat-completions requests carry the full context. A resumed
    // session starts from the history its recorded events rebuild.
    let mut event_log = SessionLog::open();
    let mut history = rebuild_history(&event_log.replayed());
    if event_log.resumed {
        seed_system_prompt(&mut history);
    }

    // How many serialized bytes one outgoing request's messages may carry: the window the
    // provider reads, resolved once for the launch. The conversation history and the session
    // log stay whole whatever it is.
    let byte_budget = context::byte_budget();

    // Resolve this workspace's provider settings and report what they settled on before
    // any turn, so the window shows the endpoint and model the turns will use. The API key
    // resolves here too and is never written to stdout or the session log.
    let mut settings = settings::Settings::load();
    if !write_event(
        &mut stdout,
        &mut event_log,
        &Event::Config {
            base_url: settings.base_url().unwrap_or_default().to_string(),
            model: settings.model().unwrap_or_default().to_string(),
        },
    ) {
        std::process::exit(1);
    }

    // Report the workspace's saved direction, if any, so the GUI can show the
    // direction this launch's turns work under — fresh and resumed alike.
    if let Some(direction_text) = direction::read() {
        if !write_event(&mut stdout, &mut event_log, &Event::Direction { text: direction_text }) {
            std::process::exit(1);
        }
    }

    // Cancellation never queues behind a running turn: the stdin reader raises
    // this flag and the streaming reader re-checks it between socket reads.
    let cancel = Arc::new(AtomicBool::new(false));
    let (requests, received) = mpsc::channel::<terminal::AgentMessage>();
    // The workspace terminal starts on the first `TerminalInput`; its shell and
    // reader thread live until it exits.
    let mut terminal: Option<terminal::Terminal> = None;
    // Tool approvals travel on their own channel so the stdin reader can hand a
    // running turn its answer without queueing behind the request loop.
    let (approvals, answers) = mpsc::channel::<Request>();
    spawn_request_reader(requests.clone(), approvals, Arc::clone(&cancel));

    // The loop ends once stdin has closed and no terminal is still running: a
    // terminal's queued output and exit drain first, so the last screen and the
    // shell's exit code are still reported before the launch ends.
    let mut stdin_closed = false;
    loop {
        if stdin_closed && terminal.is_none() {
            break;
        }

        let message = match received.recv() {
            Ok(message) => message,
            Err(_) => break,
        };

        // Terminal updates from the shell's reader thread become events directly;
        // requests fall through to the request match below.
        let request = match message {
            terminal::AgentMessage::Request(request) => request,
            terminal::AgentMessage::StdinClosed => {
                stdin_closed = true;
                continue;
            }
            terminal::AgentMessage::Terminal(terminal::TerminalEvent::Output(text)) => {
                if !write_event(&mut stdout, &mut event_log, &Event::TerminalOutput { text }) {
                    std::process::exit(1);
                }
                continue;
            }
            terminal::AgentMessage::Terminal(terminal::TerminalEvent::Exited(code)) => {
                // The shell is gone, so further input has nowhere to go.
                terminal = None;
                if !write_event(&mut stdout, &mut event_log, &Event::TerminalExited { code }) {
                    std::process::exit(1);
                }
                continue;
            }
        };
        match request {
            Request::Shutdown => {
                let _ = stdout.flush();
                return;
            }
            Request::Cancel { turn_id } => {
                // The reader thread raises the flag itself and never forwards a
                // `Cancel`, so this arm only keeps the match exhaustive.
                eprintln!("agent-core: turn {turn_id} already marked cancelled");
            }

            Request::ApprovalResponse { call_id, .. } => {
                // The reader thread answers approvals on their own channel and never
                // forwards one here, so this arm only keeps the match exhaustive.
                eprintln!("agent-core: approval for {call_id} arrived with nothing waiting");
            }

            Request::AcceptProposal { title, description } => {
                // The accepted task runs in a fresh context: an empty message
                // vector, so the turn sees only the system prompt and the task
                // itself — never the session's conversation history. Its events
                // still go to the GUI and the session log like any other turn.
                let turn_id = next_turn_id;
                next_turn_id += 1;

                // The launch's resolved settings drive the accepted task's turn.
                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();

                // A stale cancellation must not abort the accepted turn.
                cancel.store(false, Ordering::SeqCst);

                let prompt = format!("{title}: {description}");
                let mut fresh_context: Vec<Value> = Vec::new();
                let outcome = turn::run_turn(
                    turn_id,
                    &prompt,
                    &mut fresh_context,
                    byte_budget,
                    &client,
                    &tools,
                    &cancel,
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    // A destructive tool inside the task still waits for the GUI.
                    &mut |call_id: &str| -> bool { await_approval(&answers, call_id) }
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        eprintln!("agent-core: turn {turn_id} cancelled");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} failed: {err}");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {
                        if settings.auto_commit() {
                            if let Ok(root) = std::env::current_dir() {
                                match git::Worktree::commit_all(&root, &title) {
                                    Ok(Some((hash, subject))) => {
                                        if !write_live_event(
                                            &mut stdout,
                                            &Event::CommitResult {
                                                hash: Some(hash),
                                                subject: Some(subject),
                                                error: None,
                                            },
                                        ) {
                                            std::process::exit(1);
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        eprintln!("agent-core: auto-commit skipped: {err}");
                                    }
                                }
                            }
                        }
                    }
                }
            }

            Request::NewSession => {
                // Close the log this launch was appending to, mint a fresh session
                // directory to append to instead, and drop the conversation so the
                // next turn re-seeds the system prompt. Turn ids keep counting: a new
                // session does not restart them.
                event_log.restart();
                history.clear();

                let session_id = event_log.session_id.clone();
                if !write_event(&mut stdout, &mut event_log, &Event::SessionStarted { session_id }) {
                    std::process::exit(1);
                }
            }

            Request::OpenSession { session_id } => {
                // Close the log this launch was appending to and re-open the chosen
                // past session instead: its recorded lines replay into the conversation, so
                // the next turn continues that session rather than the most recent one.
                // Turn ids keep counting across the switch.
                match event_log.open_existing(&session_id) {
                    Ok(()) => {
                        history = rebuild_history(event_log.replayed());
                        let opened = event_log.session_id.clone();
                        if !write_event(&mut stdout, &mut event_log, &Event::SessionStarted { session_id: opened }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => eprintln!("agent-core: failed to open session {session_id:?}: {err}"),
                }
            }
            Request::SetDirection { text } => {
                // Persist the direction under the workspace and report it back so the
                // GUI can show the saved direction. A failed write warns on stderr and
                // leaves the previously saved direction in place.
                if let Err(err) = direction::write(&text) {
                    eprintln!("agent-core: failed to save the direction: {err}");
                    continue;
                }
                if !write_event(&mut stdout, &mut event_log, &Event::Direction { text }) {
                    std::process::exit(1);
                }
            }

            Request::SetSettings { base_url, model } => {
                if let Err(err) = settings::save(&base_url, &model) {
                    eprintln!("agent-core: failed to save the provider settings: {err}");
                    continue;
                }
                settings = settings::Settings::load();
                if !write_event(
                    &mut stdout,
                    &mut event_log,
                    &Event::Config {
                        base_url: settings.base_url().unwrap_or_default().to_string(),
                        model: settings.model().unwrap_or_default().to_string(),
                    },
                ) {
                    std::process::exit(1);
                }
            }

            Request::UpdatePreferences { api_key, auto_commit } => {
                let base_url = settings.base_url().unwrap_or_default().to_string();
                let model = settings.model().unwrap_or_default().to_string();
                if let Err(err) = settings::save_all(&base_url, &model, api_key.as_deref(), auto_commit) {
                    eprintln!("agent-core: failed to save preferences: {err}");
                    continue;
                }
                settings = settings::Settings::load();
                if !write_live_event(
                    &mut stdout,
                    &Event::Preferences {
                        has_api_key: settings.api_key().is_some(),
                        auto_commit: settings.auto_commit(),
                    },
                ) {
                    std::process::exit(1);
                }
            }

            Request::ListChanges => {
                emit_worktree_changes(&mut stdout);
            }

            Request::StageFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::stage(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UnstageFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::unstage(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::StageAll => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::stage_all(&root) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UnstageAll => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::unstage_all(&root) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::DiscardFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::discard_file(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UndoLastCommit => {
                let event = match std::env::current_dir() {
                    Ok(root) => match git::Worktree::undo_last_commit(&root) {
                        Ok((hash, subject)) => Event::CommitResult {
                            hash: Some(hash),
                            subject: Some(format!("Undid commit: {subject}")),
                            error: None,
                        },
                        Err(err) => Event::CommitResult { hash: None, subject: None, error: Some(err) },
                    },
                    Err(err) => Event::CommitResult {
                        hash: None,
                        subject: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::ListFiles => {
                let files = std::env::current_dir()
                    .map(|root| list_workspace_files(&root))
                    .unwrap_or_default();
                if !write_live_event(&mut stdout, &Event::FileTree { files }) {
                    std::process::exit(1);
                }
            }

            Request::ReadFile { path } => {
                let event = match std::env::current_dir() {
                    Ok(root) => read_workspace_file(&root, &path),
                    Err(err) => Event::FileContent {
                        path,
                        content: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
            }

            Request::CommitTask { message } => {
                let event = match std::env::current_dir() {
                    Ok(root) => match git::Worktree::commit_all(&root, &message) {
                        Ok(Some((hash, subject))) => Event::CommitResult {
                            hash: Some(hash),
                            subject: Some(subject),
                            error: None,
                        },
                        Ok(None) => Event::CommitResult {
                            hash: None,
                            subject: None,
                            error: Some("Nothing to commit (working tree clean or not a git repo)".to_string()),
                        },
                        Err(err) => Event::CommitResult { hash: None, subject: None, error: Some(err) },
                    },
                    Err(err) => Event::CommitResult {
                        hash: None,
                        subject: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
            }

            Request::TerminalInput { text } => {
                // The shell starts on the first line of input, announced by
                // `TerminalStarted`; later lines go straight to its stdin over the PTY.
                if terminal.is_none() {
                    match terminal::spawn(requests.clone()) {
                        Ok(handle) => {
                            terminal = Some(handle);
                            if !write_event(&mut stdout, &mut event_log, &Event::TerminalStarted) {
                                std::process::exit(1);
                            }
                        }
                        Err(err) => {
                            eprintln!("agent-core: terminal could not start: {err}");
                            continue;
                        }
                    }
                }
                match terminal.as_mut() {
                    Some(active) => {
                        if let Err(err) = active.send_input(&text) {
                            eprintln!("agent-core: failed to write to the terminal: {err}");
                        }
                    }
                    None => eprintln!("agent-core: the terminal has exited; input dropped"),
                }
            }

            Request::StartDiscovery { prompt, fresh_context } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();
                cancel.store(false, Ordering::SeqCst);

                if fresh_context {
                    history.clear();
                }

                let outcome = turn::run_turn_with_mode(
                    turn_id,
                    &prompt,
                    &mut history,
                    byte_budget,
                    &client,
                    &tools,
                    &cancel,
                    true,
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    &mut |_| false,
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {}
                }
            }

            Request::RunApprovedTask { title, description } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();
                cancel.store(false, Ordering::SeqCst);

                let prompt = format!("{title}: {description}");
                let mut fresh: Vec<Value> = Vec::new();
                let outcome = turn::run_turn_with_mode(
                    turn_id,
                    &prompt,
                    &mut fresh,
                    byte_budget,
                    &client,
                    &tools,
                    &cancel,
                    false,
                    &mut |event| {
                        // Autonomous approved task: never stall on per-call approval popups.
                        if matches!(event, Event::ApprovalRequest { .. }) {
                            return;
                        }
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    &mut |_| true,
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {
                        if settings.auto_commit() {
                            if let Ok(root) = std::env::current_dir() {
                                if let Ok(Some((hash, subject))) = git::Worktree::commit_all(&root, &title) {
                                    if !write_live_event(
                                        &mut stdout,
                                        &Event::CommitResult {
                                            hash: Some(hash),
                                            subject: Some(subject),
                                            error: None,
                                        },
                                    ) {
                                        std::process::exit(1);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            Request::StartTurnWithImages { prompt, images } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();
                cancel.store(false, Ordering::SeqCst);

                let outcome = turn::run_turn_full(
                    turn_id,
                    &prompt,
                    &images,
                    &mut history,
                    byte_budget,
                    &client,
                    &tools,
                    &cancel,
                    false,
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    &mut |call_id: &str| -> bool { await_approval(&answers, call_id) },
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {}
                }
            }

            Request::StartTurn { prompt } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                // The launch's resolved settings drive this turn, the ones the launch
                // reported before the first turn went out.
                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();

                // A stale cancellation must not abort the next turn.
                cancel.store(false, Ordering::SeqCst);

                let outcome = turn::run_turn(
                    turn_id,
                    &prompt,
                    &mut history,
                    byte_budget,
                    &client,
                    &tools,
                    &cancel,
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    // A destructive tool blocks here until the GUI answers its call.
                    &mut |call_id: &str| -> bool { await_approval(&answers, call_id) }
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        eprintln!("agent-core: turn {turn_id} cancelled");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        // The GUI never sees stderr, so the failure goes on the wire too:
                        // `write_event` mirrors it into the session log like every other event.
                        eprintln!("agent-core: turn {turn_id} failed: {err}");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {}
                }
            }
        }
    }
}

/// Read NDJSON requests from stdin on its own thread so a turn in flight cannot
/// block the next request: `Cancel` raises `cancel`, an `ApprovalResponse` goes to
/// `approvals` for the turn that is waiting on it, and every other request is
/// forwarded over the channel. Closing stdin ends the thread, which drops both
/// senders, and reports `StdinClosed` so the receive loop finishes once any terminal
/// it started has exited; a tool still waiting for its answer is denied.
fn spawn_request_reader(requests: mpsc::Sender<terminal::AgentMessage>, approvals: mpsc::Sender<Request>, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    eprintln!("agent-core: failed to read stdin: {err}");
                    let _ = requests.send(terminal::AgentMessage::StdinClosed);
                    return;
                }
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            match Request::from_line(line) {
                Ok(Request::Cancel { turn_id }) => {
                    eprintln!("agent-core: cancelling turn {turn_id}");
                    cancel.store(true, Ordering::SeqCst);
                }
                Ok(request @ Request::ApprovalResponse { .. }) => {
                    // The waiting turn takes this off `approvals`; a send failing means it
                    // already stopped waiting, so nothing is left to answer.
                    if approvals.send(request).is_err() {
                        return;
                    }
                }
                Ok(request) => {
                    if requests.send(terminal::AgentMessage::Request(request)).is_err() {
                        return;
                    }
                }
                Err(err) => eprintln!("agent-core: malformed request: {err}"),
            }
        }

        // stdin closed: tell the loop no further requests will arrive, so it can
        // finish once any terminal it started has reported its exit.
        let _ = requests.send(terminal::AgentMessage::StdinClosed);
    });
}

/// Wait for the answer to one tool call: `true` only when a matching
/// `ApprovalResponse` says it is approved. Anything else denies it — an answer for a
/// different call, or stdin closing while the GUI never answered — so a tool cannot
/// run on the strength of a guess.
fn await_approval(answers: &mpsc::Receiver<Request>, call_id: &str) -> bool {
    match answers.recv() {
        Ok(Request::ApprovalResponse { call_id: answered, approved }) if answered == call_id => approved,
        Ok(other) => {
            eprintln!("agent-core: ignoring an answer that does not match {call_id:?}: {other:?}");
            false
        }
        // stdin closed with the question unanswered.
        Err(_) => false,
    }
}

/// Write one event as a newline-delimited JSON line and flush it immediately,
/// mirroring the same line into the session event log in the same order.
fn write_event(out: &mut impl Write, event_log: &mut SessionLog, event: &Event) -> bool {
    let line = match event.to_line() {
        Ok(line) => line,
        Err(err) => {
            eprintln!("agent-core: failed to serialize event: {err}");
            return false;
        }
    };
    if writeln!(out, "{line}").is_err() || out.flush().is_err() {
        eprintln!("agent-core: failed to write stdout");
        return false;
    }
    event_log.record(&line);
    true
}

/// Write a live workspace event to stdout without recording it in the session transcript log.
fn write_live_event(out: &mut impl Write, event: &Event) -> bool {
    let line = match event.to_line() {
        Ok(line) => line,
        Err(err) => {
            eprintln!("agent-core: failed to serialize live event: {err}");
            return false;
        }
    };
    if writeln!(out, "{line}").is_err() || out.flush().is_err() {
        eprintln!("agent-core: failed to write stdout");
        return false;
    }
    true
}

fn emit_worktree_changes(out: &mut impl Write) {
    let event = match std::env::current_dir() {
        Ok(root) => match git::Worktree::changes(&root) {
            Ok(list) => Event::WorktreeChanges {
                changes: list
                    .into_iter()
                    .map(|c| WorktreeChange {
                        path: c.path,
                        diff: c.diff,
                        status: c.status,
                        staged: c.staged,
                    })
                    .collect(),
                error: None,
            },
            Err(err) => Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
        },
        Err(err) => Event::WorktreeChanges {
            changes: Vec::new(),
            error: Some(format!("no working directory: {err}")),
        },
    };
    if !write_live_event(out, &event) {
        std::process::exit(1);
    }
}

fn list_workspace_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_rel_files(root, root, &mut files, 5000);
    files.sort();
    files
}

fn collect_rel_files(root: &Path, dir: &Path, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for path in children {
        if out.len() >= limit {
            break;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.')
                || matches!(name, "target" | "node_modules" | "Library" | "Applications" | "Movies" | "Music" | "Pictures")
            {
                continue;
            }
        }
        if path.is_dir() {
            collect_rel_files(root, &path, out, limit);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.display().to_string());
            }
        }
    }
}

fn read_workspace_file(root: &Path, rel: &str) -> Event {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return Event::FileContent {
            path: rel.to_string(),
            content: None,
            error: Some("invalid workspace-relative path".to_string()),
        };
    }
    let full = root.join(trimmed);
    match std::fs::read(&full) {
        Ok(bytes) => {
            if bytes.len() > 256 * 1024 {
                let slice = String::from_utf8_lossy(&bytes[..256 * 1024]).into_owned();
                Event::FileContent {
                    path: trimmed.to_string(),
                    content: Some(format!("{slice}\n\n… [truncated at 256 KB]")),
                    error: None,
                }
            } else {
                Event::FileContent {
                    path: trimmed.to_string(),
                    content: Some(String::from_utf8_lossy(&bytes).into_owned()),
                    error: None,
                }
            }
        }
        Err(err) => Event::FileContent {
            path: trimmed.to_string(),
            content: None,
            error: Some(err.to_string()),
        },
    }
}
/// Append-only NDJSON record of every event the process emits, kept under
/// `.pi/sessions/<session-id>/events.ndjson` beneath the workspace root (the
/// process working directory). Stdout stays authoritative: if the log cannot
/// be opened, or a later append fails, agent-core warns on stderr and
/// continues without it.
///
/// A launch appends to the most recent existing session directory instead of
/// minting a new one, and hands back the lines that session already recorded so
/// they can be replayed into the conversation history.
struct SessionLog {
    session_id: String,
    /// True when an existing session was resumed rather than minted.
    resumed: bool,
    file: Option<std::fs::File>,
    /// The resumed session's recorded lines, empty for a fresh session.
    replayed: Vec<String>,
}

impl SessionLog {
    /// Resume the most recent session directory under `.pi/sessions/`, opening its
    /// `events.ndjson` for appending, or mint a new session id when there is none.
    fn open() -> Self {
        let Some(sessions_dir) = sessions_dir() else {
            return SessionLog { session_id: String::new(), resumed: false, file: None, replayed: Vec::new() };
        };

        match latest_session(&sessions_dir) {
            Some(session_id) => {
                let log = sessions_dir.join(&session_id).join("events.ndjson");
                let replayed = read_lines(&log);
                let file = match std::fs::OpenOptions::new().append(true).open(&log) {
                    Ok(file) => Some(file),
                    Err(err) => {
                        eprintln!("agent-core: session {session_id} event log unavailable: {err}");
                        None
                    }
                };
                SessionLog { session_id, resumed: true, file, replayed }
            }
            // Nothing recorded yet in this workspace: mint the launch's first session.
            None => mint(&sessions_dir),
        }
    }

    /// Close the session this launch was appending to and start appending to a
    /// freshly minted session instead. Without a working directory there is nowhere
    /// to mint, so the log this launch already has stays in place.
    fn restart(&mut self) {
        let Some(sessions_dir) = sessions_dir() else {
            eprintln!("agent-core: new session unavailable: no working directory");
            return;
        };

        *self = mint(&sessions_dir);
    }

    /// Append one already-serialized NDJSON line, mirroring stdout.
    fn record(&mut self, line: &str) {
        let file = match self.file.as_mut() {
            Some(file) => file,
            None => return,
        };
        if writeln!(*file, "{line}").is_err() || file.flush().is_err() {
            eprintln!("agent-core: failed to append to the session event log; continuing without it");
            self.file = None;
        }
    }

    /// The event lines this launch inherits, empty for a fresh session.
    fn replayed(&self) -> &[String] {
        &self.replayed
    }
    /// Close the session this launch is appending to and re-open the chosen past
    /// session instead: its recorded lines replay into the conversation history, and
    /// its `events.ndjson` re-opens for appending. Fails when the session directory
    /// does not exist under `.pi/sessions/` or there is no working directory.
    fn open_existing(&mut self, session_id: &str) -> Result<(), String> {
        let sessions_dir = sessions_dir().ok_or_else(|| "no working directory".to_string())?;
        *self = open_session_dir(&sessions_dir, session_id)?;
        Ok(())
    }
}

/// `.pi/sessions/` beneath the workspace root (the process working directory), or
/// `None` when there is no working directory to hang it under.
fn sessions_dir() -> Option<PathBuf> {
    match std::env::current_dir() {
        Ok(root) => Some(root.join(".pi").join("sessions")),
        Err(err) => {
            eprintln!("agent-core: session event log unavailable: no working directory ({err})");
            None
        }
    }
}

/// Re-open one existing session directory under `sessions_dir`: read back its recorded
/// lines for replay and open its `events.ndjson` for appending. Fails when the id does
/// not name a directory under `sessions_dir`, or would escape it.
fn open_session_dir(sessions_dir: &Path, session_id: &str) -> Result<SessionLog, String> {
    // The id names one directory under `.pi/sessions/`; a path separator or `..`
    // would let it escape that directory.
    if session_id.is_empty() || session_id.contains('/') || session_id.contains("..") {
        return Err(format!("not a session id: {session_id:?}"));
    }

    let dir = sessions_dir.join(session_id);
    if !dir.is_dir() {
        return Err(format!("no session directory {}", dir.display()));
    }

    let log = dir.join("events.ndjson");
    let replayed = read_lines(&log);
    let file = match std::fs::OpenOptions::new().append(true).open(&log) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("agent-core: session {session_id} event log unavailable: {err}");
            None
        }
    };

    Ok(SessionLog { session_id: session_id.to_string(), resumed: true, file, replayed })
}

/// Create one fresh session directory under `sessions_dir` and open its log for
/// appending.
///
/// Session ids carry millisecond precision plus the process id, so two sessions
/// minted inside the same millisecond would otherwise claim one directory; wait it
/// out, and number the id after enough retries so a frozen clock cannot hang here.
fn mint(sessions_dir: &Path) -> SessionLog {
    const MAX_MINT_ATTEMPTS: u32 = 10;
    let mut session_id = crate::session_id();
    let mut attempts = 0;

    while sessions_dir.join(&session_id).exists() {
        attempts += 1;
        std::thread::sleep(std::time::Duration::from_millis(1));
        session_id = crate::session_id();

        if attempts >= MAX_MINT_ATTEMPTS {
            session_id = format!("{session_id}-r{attempts}");
            break;
        }
    }

    let dir = sessions_dir.join(&session_id);
    let file = match std::fs::create_dir_all(&dir).and_then(|_| std::fs::File::create(dir.join("events.ndjson"))) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("agent-core: session {session_id} event log unavailable: {err}");
            None
        }
    };

    SessionLog { session_id, resumed: false, file, replayed: Vec::new() }
}


/// Name of the most recent session directory under `sessions_dir`, or `None`
/// when the workspace has none yet. Session ids begin with a UTC stamp, so the
/// lexicographically greatest directory name is the most recent session.
fn latest_session(sessions_dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(sessions_dir).ok()?;
    let mut latest: Option<String> = None;

    for entry in entries.flatten() {
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if latest.as_deref().is_none_or(|current| name.as_str() > current) {
            latest = Some(name);
        }
    }

    latest
}

/// Read one session log back as its recorded NDJSON lines. A session directory
/// without a log replays as an empty history, so the launch still appends to it.
fn read_lines(path: &Path) -> Vec<String> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) => {
            eprintln!("agent-core: failed to read the session event log {}: {err}", path.display());
            return Vec::new();
        }
    };

    contents.lines().filter(|line| !line.trim().is_empty()).map(str::to_string).collect()
}

/// Seed the system prompt at the front of a resumed history: replaying events
/// rebuilds the conversation but never sees the prompt the first turn was given.
/// A fresh session keeps its history empty and `turn::run_turn` seeds it.
fn seed_system_prompt(history: &mut Vec<Value>) {
    if history.iter().any(|message| message["role"] == "system") {
        return;
    }

    history.insert(0, json!({
        "role": "system",
        "content": turn::system_prompt(&ToolRegistry::new(), direction::read().as_deref()),
    }));
}

/// Rebuild the conversation history a session's recorded event lines describe.
///
/// `turn_started.prompt` becomes the user message, consecutive
/// `assistant_delta` texts concatenate into one assistant message, and a
/// `tool_call` together with its `tool_result` becomes an assistant `tool_calls`
/// entry followed by the matching `tool` message.
///
/// A turn that ended cancelled or failed keeps its user prompt and loses the
/// half-finished reply it never completed; a log that stops mid-turn is treated
/// the same way, since the process died before reporting how far it got.
fn rebuild_history(lines: &[String]) -> Vec<Value> {
    let mut history: Vec<Value> = Vec::new();
    let mut turn: Option<TurnReplay> = None;

    for line in lines {
        let event = match serde_json::from_str::<Event>(line) {
            Ok(event) => event,
            Err(err) => {
                eprintln!("agent-core: ignoring a malformed session line: {err}");
                continue;
            }
        };

        match event {
            Event::TurnStarted { prompt, .. } => {
                // Any reply the previous turn left unreported is dropped, and its
                // prompt stays in the history.
                turn = Some(TurnReplay { text: String::new(), calls: Vec::new(), messages: Vec::new() });
                history.push(json!({ "role": "user", "content": prompt }));
            }
            Event::AssistantDelta { text, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.text.push_str(&text);
                }
            }
            Event::ToolCall { call_id, name, input, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.calls.push(ToolCall { id: call_id, name, arguments: input });
                }
            }
            Event::ToolResult { call_id, output, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.record_result(&call_id, &output);
                }
            }
            Event::TurnCompleted { .. } => {
                if let Some(current) = turn.take() {
                    history.extend(current.finish());
                }
            }
            // No final answer, so no reply to replay: the prompt stays, the
            // half-finished turn does not.
            Event::TurnCancelled { .. } | Event::TurnFailed { .. } => turn = None,

            // An approval question carries no conversation either: the call and its
            // result around it are what the history needs.
            Event::ApprovalRequest { .. } => {}

            // A proposal question, a changed-files report, and a per-file diff carry no
            // conversation either: they belong to the window's review, not the chat history.
            Event::Proposal { .. } | Event::FilesChanged { .. } | Event::FileDiff { .. } => {}

            // A session boundary carries no conversation: the log it opens is the one
            // being rebuilt, so replaying it adds nothing.
            Event::SessionStarted { .. } => {}

            // The saved direction belongs to the window's display, not the chat
            // history: the system prompt carries it into every turn.
            Event::Direction { .. } => {}

            // The launch's provider report belongs to the window's settings, not the
            // conversation: replaying it adds no message.
            Event::Config { .. } => {}

            // The terminal's screen and its lifetime belong to the terminal pane, not
            // the conversation: replaying them adds no message.
            Event::TerminalStarted
            | Event::TerminalOutput { .. }
            | Event::TerminalExited { .. }
            | Event::ReasoningDelta { .. }
            | Event::ToolStreaming { .. }
            | Event::WorktreeChanges { .. }
            | Event::CommitResult { .. }
            | Event::Preferences { .. }
            | Event::FileTree { .. }
            | Event::FileContent { .. }
            | Event::PlanUpdated { .. } => {}
        }
    }

    history
}

/// One turn's events folded into chat-completions messages while a session is
/// replayed. `text` and `calls` hold the assistant message under assembly; a tool
/// result settles it first so its `tool` messages follow those `tool_calls`.
struct TurnReplay {
    text: String,
    calls: Vec<ToolCall>,
    messages: Vec<Value>,
}

impl TurnReplay {
    /// Record one tool result: settle the assistant message that asked for the
    /// tools, then append the `tool` message carrying this call's output.
    fn record_result(&mut self, call_id: &str, output: &str) {
        let assistant = self.drain_assistant();
        self.messages.extend(assistant);
        self.messages.push(json!({ "role": "tool", "tool_call_id": call_id, "content": output }));
    }

    /// Every message this completed turn ends with, including the final reply.
    fn finish(mut self) -> Vec<Value> {
        let assistant = self.drain_assistant();
        self.messages.extend(assistant);
        self.messages
    }

    /// Take the assistant message under assembly, if anything was streamed or
    /// requested, and leave the next one empty.
    fn drain_assistant(&mut self) -> Option<Value> {
        if self.text.is_empty() && self.calls.is_empty() {
            return None;
        }

        let mut message = json!({ "role": "assistant" });
        if !self.text.is_empty() {
            message["content"] = json!(self.text.clone());
        }
        if !self.calls.is_empty() {
            message["tool_calls"] =
                Value::Array(self.calls.iter().map(ToolCall::to_message).collect());
        }

        self.text.clear();
        self.calls.clear();
        Some(message)
    }
}

/// Mint one session id: a UTC timestamp with millisecond precision plus the
/// process id, filesystem-safe and distinct per launch.
fn session_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let today = secs.rem_euclid(86_400);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}-{}",
        year,
        month,
        day,
        today / 3600,
        (today / 60) % 60,
        today % 60,
        now.subsec_millis(),
        std::process::id()
    )
}

/// Days since the Unix epoch as (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_from_days_matches_known_utc_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(10_957), (2000, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29)); // leap day
        assert_eq!(civil_from_days(19_783), (2024, 3, 1));
    }

    #[test]
    fn session_id_is_a_utc_stamp_plus_the_pid() {
        let id = session_id();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 4, "expected date-time-millis-pid, got {id:?}");
        assert_eq!(parts[0].len(), 8, "expected a compact UTC date");
        assert_eq!(parts[1].len(), 6, "expected a compact UTC time");
        assert_eq!(parts[2].len(), 3, "expected millisecond precision");
        assert!(parts.iter().all(|part| part.chars().all(|c| c.is_ascii_digit())));
        assert_eq!(parts[3], std::process::id().to_string());
    }

    #[test]
    fn a_matching_answer_decides_the_tool() {
        let (sent, answers) = mpsc::channel::<Request>();
        sent.send(Request::ApprovalResponse { call_id: "call_write_1".into(), approved: true }).unwrap();
        assert!(await_approval(&answers, "call_write_1"));

        // An answer for a different call is not this call's approval.
        sent.send(Request::ApprovalResponse { call_id: "call_write_2".into(), approved: true }).unwrap();
        assert!(!await_approval(&answers, "call_write_1"), "an answer for another call denies");
    }

    #[test]
    fn a_closed_stdin_denies_the_tool() {
        let (sent, answers) = mpsc::channel::<Request>();
        drop(sent);

        assert!(!await_approval(&answers, "call_write_1"), "no answer means no run");
    }
}
