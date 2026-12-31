//! Supervision for the `agent-core` child process.
//!
//! The GUI never talks to the model itself: it spawns the `agent-core` binary,
//! writes NDJSON [`Request`]s to its stdin, and forwards the NDJSON
//! [`Event`]s read from its stdout to the caller through [`Update`].

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use protocol::{Event, Request};

/// Shown when the `agent-core` binary cannot be located.
pub const MISSING_BINARY: &str = "agent-core binary not found: run `cargo build -p agent-core`, \
or set AGENT_CORE_BIN to the path of the binary";

/// What the agent process reported back to the GUI.
#[derive(Debug, PartialEq)]
pub enum Update {
    /// One protocol event, in the order it arrived on stdout.
    Event(Event),
    /// The child process exited; carries its exit status.
    Exited(ExitStatus),
    /// Something went wrong outside the protocol (unreadable stdout, ...).
    Failed(String),
}

/// A running `agent-core` child process.
#[derive(Debug, Clone)]
pub struct Agent {
    requests: Sender<Request>,
    pid: u32,
}

impl Agent {
    pub fn respond_desk_action(&self,id:&str,outcome:String)->bool{
        self.requests.send(Request::DeskActionResponse{proposal_id:id.into(),outcome}).is_ok()
    }

    pub fn record_desk_receipt(&self,prompt:&str,message:String)->bool{
        self.requests.send(Request::RecordDeskReceipt{prompt:prompt.into(),message}).is_ok()
    }

    /// Ask the agent to run one turn against `prompt`.
    pub fn start_turn(&self, prompt: &str) -> bool {
        self.requests.send(Request::StartTurn { prompt: prompt.to_string() }).is_ok()
    }

    /// Ask the agent to run one turn with attached image data URLs.
    pub fn start_desk_turn(&self, prompt: &str,active_work:Vec<protocol::desk::ActiveWork>,invocation_id:String,images:Vec<String>) -> bool {
        self.requests.send(Request::StartDeskTurn { prompt: prompt.to_owned(),active_work,invocation_id,images }).is_ok()
    }

    pub fn start_turn_with_images(&self, prompt: &str, images: Vec<String>) -> bool {
        self.requests.send(Request::StartTurnWithImages {
            prompt: prompt.to_string(),
            images,
        }).is_ok()
    }

    /// Run a read-only discovery turn (Build/Maintain/Auto/Decision follow-up).
    pub fn start_discovery(&self, prompt: &str, fresh_context: bool) -> bool {
        self.requests.send(Request::StartDiscovery { prompt: prompt.to_string(), fresh_context,mode:protocol::planning::Mode::Work }).is_ok()
    }

    /// Run an operator-approved task autonomously in a fresh context.
    pub fn start_planning(&self,prompt:&str,fresh_context:bool,mode:protocol::planning::Mode)->bool{self.requests.send(Request::StartDiscovery{prompt:prompt.into(),fresh_context,mode}).is_ok()}
    pub fn run_approved_task(&self, title: &str, description: &str) -> bool {
        self.requests.send(Request::RunApprovedTask { title: title.to_string(), description: description.to_string() }).is_ok()
    }

    pub fn run_scoped_task(&self,title:&str,description:&str,scope:protocol::task_scope::Scope)->bool{
        self.requests.send(Request::RunScopedTask{title:title.into(),description:description.into(),scope}).is_ok()
    }
    pub fn start_desk_discovery(&self,proposal_id:&str,action:protocol::desk::DispatchAction,prompt:&str)->bool{
        self.requests.send(Request::StartDeskDiscovery{proposal_id:proposal_id.into(),action,prompt:prompt.into(),mode:protocol::planning::Mode::Work}).is_ok()
    }
    pub fn start_linked_planning(&self,proposal_id:&str,action:protocol::desk::DispatchAction,prompt:&str,mode:protocol::planning::Mode)->bool{self.requests.send(Request::StartDeskDiscovery{proposal_id:proposal_id.into(),action,prompt:prompt.into(),mode}).is_ok()}
    pub fn resume_verified_task(&self,id:&str,pending_session:&str,task_id:&str,basis:protocol::action_history::DiscoveryBasis)->bool{self.requests.send(Request::ResumeVerifiedTask{proposal_id:id.into(),pending_session:pending_session.into(),task_id:task_id.into(),basis}).is_ok()}
    pub fn run_verification(&self,id:&str,basis:protocol::action_history::DiscoveryBasis,advance_after_pass:bool)->bool{self.requests.send(Request::RunVerification{proposal_id:id.into(),basis,advance_after_pass}).is_ok()}
    pub fn run_temporary_verification(&self,id:&str,basis:protocol::action_history::DiscoveryBasis,focus:String,original_request:String,exact_command:Option<String>)->bool{self.requests.send(Request::RunTemporaryVerification{proposal_id:id.into(),basis,focus,original_request,exact_command}).is_ok()}
    pub fn resume_desk_task(&self,proposal_id:&str,pending_session:&str,task_id:&str,title:&str,description:&str,guard:protocol::desk::DirectTaskGuard)->bool{
        self.requests.send(Request::ResumeDeskTask{proposal_id:proposal_id.into(),pending_session:pending_session.into(),task_id:task_id.into(),title:title.into(),description:description.into(),guard}).is_ok()
    }
    pub fn run_desk_task(&self,proposal_id:&str,action:protocol::desk::DispatchAction,title:&str,description:&str,authority:protocol::desk::TaskAuthority)->bool{
        self.requests.send(Request::RunDeskTask{proposal_id:proposal_id.into(),action,title:title.into(),description:description.into(),authority}).is_ok()
    }
    /// Close the session the agent is appending to and start a new one: the agent
    /// mints a fresh session directory, drops its conversation history, and reports
    /// it back as `session_started`.
    pub fn new_session(&self) -> bool {
        self.requests.send(Request::NewSession).is_ok()
    }

    /// Re-open a past session: the agent closes the log it is appending to, re-opens
    /// `session_id`'s recorded log, replays its events into its conversation history, and
    /// reports the switch back as `session_started` naming that session.
    pub fn open_session(&self, session_id: &str) -> bool {
        self.requests.send(Request::OpenSession { session_id: session_id.to_string() }).is_ok()
    }

    /// Abandon the turn the agent is streaming: the agent stops reading the
    /// endpoint and reports it back as `turn_cancelled`.
    pub fn cancel(&self, turn_id: u64) -> bool {
        self.requests.send(Request::Cancel { turn_id }).is_ok()
    }

    /// Answer one `approval_request`: the agent is blocked on `call_id` and runs the
    /// tool only when `approved` is true. Anything else is reported to the model as a
    /// denial.
    pub fn answer_approval(&self, call_id: &str, approved: bool) {
        let _ = self.requests.send(Request::ApprovalResponse { call_id: call_id.to_string(), approved });
    }

    /// Accept one task proposal: the agent runs `title` + `description` as a turn
    /// in a fresh context, without the session's conversation history.
    pub fn start_task(&self, title: &str, description: &str) {
        let _ = self.requests.send(Request::AcceptProposal {
            title: title.to_string(),
            description: description.to_string(),
        });
    }

    /// Persist the workspace direction: the agent writes `text` to `PROJECT_DIRECTION.md`
    /// under the workspace root and reports it back as `direction`, so every later turn's
    /// system prompt carries it and relaunches in the same workspace resume it.
    pub fn set_direction(&self, text: &str) {
        let _ = self.requests.send(Request::SetDirection { text: text.to_string() });
    }
    /// Ask the agent to exit cleanly. The writer thread closes stdin afterwards,
    /// Persist the workspace provider settings: the agent writes `base_url` and `model` into
    /// `.pi/settings.json` under the workspace root — leaving the saved API key alone — resolves
    /// them again, and reports what it settled on as `config`, so every later turn drives the
    /// endpoint and model just saved.
    pub fn set_settings(&self, base_url: &str, model: &str) {
        let _ = self.requests.send(Request::SetSettings {
            base_url: base_url.to_string(),
            model: model.to_string(),
        });
    }

    pub fn configure_provider(&self, base_url: &str, model: &str, api_key: Option<&str>, auto_commit: Option<bool>, verify_command: Option<String>, director_preset: Option<String>) {
        let _ = self.requests.send(Request::ConfigureProvider {
            base_url: base_url.into(), model: model.into(), api_key: api_key.map(str::to_owned), auto_commit, verify_command, director_preset,
        });
    }

    /// Forward one line of typed text to the workspace terminal's shell: the agent
    /// spawns the shell on the first line, announced by `terminal_started`, and writes the
    /// line to its stdin over the PTY. The screen the shell draws comes back as
    /// `terminal_output`, and its exit as `terminal_exited`.
    /// The text is written to the shell exactly as given, so the caller carries the line's
    /// newline: a shell runs a command only once its stdin sees one.
    pub fn terminal_input(&self, text: &str) {
        let _ = self.requests.send(Request::TerminalInput { text: text.to_string() });
    }

    pub fn get_preferences(&self) {
        let _ = self.requests.send(Request::GetPreferences);
    }

    /// Update optional workspace preferences (API key and auto-commit toggle).
    pub fn update_preferences(&self, api_key: Option<&str>, auto_commit: Option<bool>, verify_command: Option<String>, director_preset: Option<String>) {
        let _ = self.requests.send(Request::UpdatePreferences {
            api_key: api_key.map(str::to_string),
            auto_commit,
            verify_command,
            director_preset,
        });
    }

    pub fn refresh_changes(&self) {
        let _ = self.requests.send(Request::RefreshChanges);
    }

    /// Request a live git worktree diff snapshot.
    pub fn list_changes(&self) {
        let _ = self.requests.send(Request::ListChanges);
    }

    /// Stage one workspace-relative path in git.
    pub fn stage_file(&self, path: &str) {
        let _ = self.requests.send(Request::StageFile { path: path.to_string() });
    }

    /// Unstage one workspace-relative path in git.
    pub fn unstage_file(&self, path: &str) {
        let _ = self.requests.send(Request::UnstageFile { path: path.to_string() });
    }

    /// Commit current workspace changes locally.
    pub fn commit_task(&self, message: &str) {
        let _ = self.requests.send(Request::CommitTask { message: message.to_string() });
    }

    /// Stage all workspace changes.
    pub fn stage_all(&self) {
        let _ = self.requests.send(Request::StageAll);
    }

    /// Unstage all workspace changes.
    pub fn unstage_all(&self) {
        let _ = self.requests.send(Request::UnstageAll);
    }

    /// Discard changes to one workspace-relative path.
    pub fn discard_file(&self, path: &str) {
        let _ = self.requests.send(Request::DiscardFile { path: path.to_string() });
    }

    /// Soft-reset the latest local commit (`git reset --soft HEAD~1`).
    pub fn undo_last_commit(&self) {
        let _ = self.requests.send(Request::UndoLastCommit);
    }

    /// Request the workspace file list for the Files tab.
    pub fn list_files(&self) {
        let _ = self.requests.send(Request::ListFiles);
    }

    /// Read one workspace file for the Files viewer.
    pub fn read_file(&self, path: &str) {
        let _ = self.requests.send(Request::ReadFile { path: path.to_string() });
    }

    /// so the agent also exits if it never answers the shutdown.
    pub fn shutdown(&self) {
        let _ = self.requests.send(Request::Shutdown);
    }

    /// The child process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

/// Spawn `binary` with piped stdin/stdout and start the stdin writer and
/// stdout reader threads, leaving the child in this launch's working directory.
/// Both threads report through `updates`.
pub fn start(binary: &Path, updates: Sender<Update>) -> Result<Agent, String> {
    spawn(binary, None, updates)
}

/// Spawn `binary` with `root` as the child's working directory — the workspace the
/// agent takes on — piped exactly as [`start`].
///
/// `root` is what every tool path and every `.pi/` session directory resolve against,
/// so taking on another workspace means a new child started in the new directory,
/// not a request the running agent has to reinterpret.
pub fn start_in(binary: &Path, root: &Path, updates: Sender<Update>) -> Result<Agent, String> {
    spawn(binary, Some(root), updates)
}

/// Spawn `binary` with piped stdin/stdout and start the stdin writer and stdout
/// reader threads. `None` for `root` leaves the child in the launch's working
/// directory, which is what [`start`] does; `Some(root)` starts it in that
/// workspace instead. Both threads report through `updates`.
fn spawn(binary: &Path, root: Option<&Path>, updates: Sender<Update>) -> Result<Agent, String> {
    let mut command = Command::new(binary);
    // Finder launches use a minimal PATH. Preserve explicit provider/tool choices first.
    let mut paths: Vec<_> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".cargo/bin"));
    }
    paths.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    if let Ok(path) = std::env::join_paths(paths) { command.env("PATH", path); }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());

    if let Some(root) = root {
        command.current_dir(root);
    }

    let child = command
        .spawn()
        .map_err(|err| format!("failed to spawn {}: {err}", binary.display()))?;

    let pid = child.id();
    let child = Arc::new(Mutex::new(Some(child)));

    let (requests, received) = mpsc::channel::<Request>();
    let stdin = take_stdin(&child)?;
    let writer_child = Arc::clone(&child);
    let writer_updates = updates.clone();
    thread::spawn(move || {
        write_requests(stdin, received);
        report_exit(&writer_child, &writer_updates);
    });

    let stdout = BufReader::new(take_stdout(&child)?);
    thread::spawn(move || {
        read_events(stdout, &updates);
        report_exit(&child, &updates);
    });

    Ok(Agent { requests, pid })
}

/// Take the child's piped stdin, if it has one.
fn take_stdin(child: &Arc<Mutex<Option<Child>>>) -> Result<ChildStdin, String> {
    let mut guard = child.lock().map_err(|_| "agent child lock poisoned")?;
    let child = guard.as_mut().ok_or("agent child is already gone")?;

    child
        .stdin
        .take()
        .ok_or_else(|| "agent-core stdin was not piped".to_string())
}

/// Take the child's piped stdout, if it has one.
fn take_stdout(child: &Arc<Mutex<Option<Child>>>) -> Result<ChildStdout, String> {
    let mut guard = child.lock().map_err(|_| "agent child lock poisoned")?;
    let child = guard.as_mut().ok_or("agent child is already gone")?;

    child
        .stdout
        .take()
        .ok_or_else(|| "agent-core stdout was not piped".to_string())
}

/// Write one NDJSON request per received [`Request`], stopping at shutdown.
fn write_requests(mut stdin: impl Write, requests: Receiver<Request>) {
    for request in requests {
        let line = match serde_json::to_string(&request) {
            Ok(line) => line,
            Err(err) => {
                eprintln!("gui: failed to serialize request: {err}");
                continue;
            }
        };

        if writeln!(stdin, "{line}").is_err() || stdin.flush().is_err() {
            break;
        }
        if matches!(request, Request::Shutdown) {
            break;
        }
    }

    // `stdin` is dropped here: closing the pipe lets the agent exit even if it
    // never received a `Shutdown`.
}

/// Forward every parseable event line until the agent closes stdout.
fn read_events(mut stdout: impl BufRead, updates: &Sender<Update>) {
    let mut line = String::new();

    loop {
        line.clear();
        match stdout.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(err) => {
                let _ = updates.send(Update::Failed(format!("failed to read agent stdout: {err}")));
                return;
            }
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match serde_json::from_str::<Event>(trimmed) {
            Ok(event) => {
                if updates.send(Update::Event(event)).is_err() {
                    return;
                }
            }
            Err(err) => eprintln!("gui: ignoring malformed agent line {trimmed:?}: {err}"),
        }
    }
}

/// Reap the child exactly once, whichever thread gets there first.
fn report_exit(child: &Arc<Mutex<Option<Child>>>, updates: &Sender<Update>) {
    let mut guard = match child.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };

    let status = match guard.as_mut() {
        Some(child) => match child.wait() {
            Ok(status) => status,
            Err(_) => return,
        },
        None => return,
    };

    let _ = updates.send(Update::Exited(status));
}

/// Locate the `agent-core` binary.
///
/// `AGENT_CORE_BIN` wins, then the `agent-core` next to the current executable,
/// then `target/{debug,release}/agent-core` in this workspace.
pub fn resolve_binary() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("AGENT_CORE_BIN") {
        if !path.trim().is_empty() {
            return Some(PathBuf::from(path));
        }
    }

    let mut candidates = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(agent_binary_name()));
        }
    }

    // `crates/gui` -> workspace root.
    if let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent) {
        let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
        candidates.push(root.join("target").join(profile).join(agent_binary_name()));
    }

    candidates.into_iter().find(|path| path.is_file())
}

/// The platform-specific name of the `agent-core` executable.
fn agent_binary_name() -> String {
    if cfg!(windows) {
        "agent-core.exe".to_string()
    } else {
        "agent-core".to_string()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_written_as_ndjson_lines_and_stop_at_shutdown() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::StartTurn { prompt: "hello".into() }).unwrap();
        requests.send(Request::Shutdown).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [
            r#"{"type":"start_turn","prompt":"hello"}"#,
            r#"{"type":"shutdown"}"#,
        ]);
    }

    #[test]
    fn an_open_session_request_is_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::OpenSession { session_id: "20260101-120000-001-4242".into() }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [r#"{"type":"open_session","session_id":"20260101-120000-001-4242"}"#]);
    }

    #[test]
    fn a_cancel_request_is_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::StartTurn { prompt: "hello".into() }).unwrap();
        requests.send(Request::Cancel { turn_id: 3 }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [
            r#"{"type":"start_turn","prompt":"hello"}"#,
            r#"{"type":"cancel","turn_id":3}"#
        ]);
    }

    #[test]
    fn an_approval_answer_is_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::StartTurn { prompt: "write a note".into() }).unwrap();
        requests.send(Request::ApprovalResponse { call_id: "call_write_1".into(), approved: false }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [
            r#"{"type":"start_turn","prompt":"write a note"}"#,
            r#"{"type":"approval_response","call_id":"call_write_1","approved":false}"#
        ]);
    }

    #[test]
    fn an_accept_proposal_is_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::AcceptProposal { title: "Add changelog".into(), description: "Write a CHANGELOG entry".into() }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [
            r#"{"type":"accept_proposal","title":"Add changelog","description":"Write a CHANGELOG entry"}"#
        ]);
    }

    #[test]
    fn a_saved_direction_is_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::SetDirection { text: "keep the rewrite minimal".into() }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [r#"{"type":"set_direction","text":"keep the rewrite minimal"}"#]);
    }

    #[test]
    fn saved_provider_settings_are_written_as_ndjson() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::SetSettings { base_url: "http://127.0.0.1:8080/v1".into(), model: "strata-local".into() }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [r#"{"type":"set_settings","base_url":"http://127.0.0.1:8080/v1","model":"strata-local"}"#]);
    }

    #[test]
    fn typed_terminal_text_is_written_as_ndjson_with_its_newline() {
        let (requests, receiver) = mpsc::channel();
        requests.send(Request::TerminalInput { text: "printf hi\n".to_string() }).unwrap();
        drop(requests);

        let mut written: Vec<u8> = Vec::new();
        write_requests(&mut written, receiver);

        let written = String::from_utf8(written).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines, [r#"{"type":"terminal_input","text":"printf hi\n"}"#]);
    }

    #[test]
    fn events_keep_their_order_and_malformed_lines_are_skipped() {
        let (updates, received) = mpsc::channel();
        let stdout = concat!(
            r#"{"type":"turn_started","turn_id":1,"prompt":"hi"}"#,
            "\nnot json\n",
            r#"{"type":"assistant_delta","turn_id":1,"text":"there"}"#,
            "\n\n",
        );

        read_events(stdout.as_bytes(), &updates);
        drop(updates);

        let updates: Vec<Update> = received.try_iter().collect();
        assert_eq!(
            updates,
            [
                Update::Event(Event::TurnStarted { turn_id: 1, prompt: "hi".into() }),
                Update::Event(Event::AssistantDelta { turn_id: 1, text: "there".into() }),
            ]
        );
    }
}
