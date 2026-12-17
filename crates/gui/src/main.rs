//! The windowed GUI: a minimal AppKit window fed by the `agent-core` child process.
//!
//! A thread sidebar on the left lists every session under `.pi/sessions/`; clicking one
//! sends `open_session`, and the agent re-opens that session's log, replays it into the
//! conversation, and answers `session_started`, which repaints the transcript from that
//! session's own recorded events. The window itself is a transcript — streamed assistant
//! conversation, and tool rows — over a prompt field with Send, Auto, Cancel, Build, Maintain, and New session buttons, plus a status line
//! for anything the agent reports outside the protocol. Assistant text is rendered as markdown:
//! `gui::markdown` turns the rows into HTML and the window loads them into a `WKWebView` pane, so
//! headings, bold text, and fenced code blocks arrive styled rather than as literal markers.
//! Later repaints patch that pane instead of reloading it: `markdown::update` names only the rows
//! that changed or arrived, so a streaming reply never disturbs a pending Decision Card, and the
//! pane sticks to the bottom only when the operator was already there.
//! Under the transcript sits the terminal: a line typed to the workspace shell goes out as
//! `terminal_input`, and the rendered screen the agent reports as `terminal_output` is painted in
//! its own `WKWebView` pane by `gui::terminal` — escaped monospace HTML, so shell output is text
//! and never markup. A screen that did not change asks the pane for nothing.
//! A destructive tool call is gated per call, and a task proposal is gated the same way,
//! both as Decision Cards in the transcript rather than modal dialogs: an
//! `approval_request` renders an Allow/Deny card and a `proposal` an Accept/Decline one.
//! Each button posts its choice to the window through a `WKScriptMessageHandler`, which
//! records the answer on that card and forwards it — `answer_approval` for a tool call,
//! `start_task` for an accepted proposal, or the declined status line for a declined one.
//! The agent is waiting on the answer either way, and the files an accepted task changed
//! land on the status line.
//! Maintain is the one button that needs no typing: it sends a turn asking the agent to
//! review the workspace and surface each fix through that same proposal tool.
//! Auto runs that loop without the presses: it sends the same planning turn and sets the auto
//! flag, so `drain_updates` accepts every proposal and allows every gated call on its own — the
//! window standing in for the operator — until a failed turn, a cancelled turn, a Cancel press,
//! a session switch, or a workspace switch clears the flag.
//! Open Workspace… takes on another directory: a directory-only `NSOpenPanel` pick shuts the
//! current child down, respawns it with that directory as its working directory, and clears the
//! transcript, the thread sidebar, and the direction and provider-settings fields, so the window
//! shows what that workspace holds rather than what the last one did.
//! The provider settings live behind Settings…: a button beside Save direction opens a modal
//! window holding this workspace's endpoint and model, and its Save sends the very same
//! `set_settings` request the agent writes into `.pi/settings.json`, while Cancel leaves both
//! alone. Nothing provider-shaped sits inline in the main window any more.
//! The whole window is dark: the app's appearance is forced to `NSAppearanceNameDarkAqua` at
//! launch, and `markdown` and `terminal` paint their panes in the same dark palette, so the native
//! chrome, the transcript, and the terminal read as one surface on a light-mode Mac too.
//!
//! Agent events arrive from the child's stdout reader thread and are drained onto the
//! main thread by a timer. At launch the transcript is
//! repainted from the most recent `.pi/sessions/<id>/events.ndjson`, the same
//! log `agent-core` resumes from, so a relaunch continues the prior chat.

use std::cell::OnceCell;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton,
    NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSTextField, NSWindow,
    NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView, WKWebViewConfiguration,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRect, NSString, NSSize, NSTimer,
};

use gui::{agent, auto, build, maintain, markdown, session, terminal, transcript};
use protocol::Event;

/// How often the main thread drains agent updates off the channel.
const DRAIN_INTERVAL: f64 = 0.05;

fn main() {
    let mtm = MainThreadMarker::new().expect("the GUI must run on the main thread");

    let app = NSApplication::sharedApplication(mtm);

    // Dark end to end: the app is forced to the dark appearance rather than left to the
    // system setting, so the native window chrome, buttons, fields, and the open panel sit on
    // the same dark surface the transcript and terminal panes are painted in, even on a Mac
    // set to light. Nothing here can silently fall back: AppKit defines this name, so a
    // `None` means the appearance is unavailable and the launch stops loudly instead of
    // showing light native widgets around dark panes.
    // SAFETY: `NSAppearanceNameDarkAqua` is an AppKit constant: it is only read here, never
    // written, and AppKit owns it for the life of the process.
    let appearance = unsafe { NSAppearance::appearanceNamed(&NSAppearanceNameDarkAqua) }
        .expect("AppKit must know the dark appearance name");
    app.setAppearance(Some(&appearance));

    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    app.run();
}

/// What the window shows and what the agent child has reported.
#[derive(Debug, Default)]
struct UiState {
    transcript: transcript::Transcript,
    /// What the transcript pane was last painted with, so the next repaint names only the
    /// rows that changed or arrived instead of reloading the whole document.
    painted: markdown::Painted,
    /// What the terminal pane was last given: the batch it already shows, so a screen that
    /// did not change asks the pane for nothing.
    terminal_painted: terminal::Painted,
    /// The batch the shell last drew, which is what the terminal pane is caught up with on
    /// the next repaint: kept apart from what the pane shows so a batch that arrived while
    /// the pane was still loading is not lost.
    terminal_batch: Option<String>,
    /// The agent child process, once it is up.
    /// The workspace root the agent child was started in: the directory its session logs
    /// and tool paths resolve against. The launch's directory, or the one an
    /// `Open Workspace…` pick replaced it with.
    workspace: Option<PathBuf>,
    agent: Option<agent::Agent>,
    /// The turn currently streaming, if any: what the Cancel button abandons.
    streaming_turn: Option<u64>,
    /// Auto mode: while it is set the window answers every Decision Card itself, so a
    /// proposal is accepted and its step runs, and a gated tool call is allowed, with no
    /// operator press in between. A failed turn, a cancelled turn, a Cancel press, a
    /// session switch, and a workspace switch all clear it.
    auto: bool,
    /// Agent updates waiting to be drained onto the main thread.
    updates: Option<Receiver<agent::Update>>,
    /// Something worth showing that is not protocol traffic.
    status: Option<String>,
}

/// The delegate's long-lived handles, set while the window is built.
#[derive(Default)]
struct DelegateIvars {
    state: RefCell<UiState>,
    window: OnceCell<Retained<NSWindow>>,
    /// The transcript pane: a web view showing every row, with assistant text rendered
    /// as markdown by `gui::markdown`.
    transcript_view: OnceCell<Retained<WKWebView>>,
    /// The terminal pane: a web view showing the workspace shell's rendered screen as
    /// escaped monospace HTML, painted by `gui::terminal`.
    terminal_view: OnceCell<Retained<WKWebView>>,
    status_label: OnceCell<Retained<NSTextField>>,
    prompt_field: OnceCell<Retained<NSTextField>>,
    /// The terminal field: the line the Run button forwards to the workspace shell.
    terminal_field: OnceCell<Retained<NSTextField>>,
    /// The direction field: the text the Save button persists as the workspace direction.
    direction_field: OnceCell<Retained<NSTextField>>,
    /// The provider-settings modal: the window `Settings…` runs modally, holding this
    /// workspace's endpoint and model. Built once at launch and kept out of the main window's
    /// content view, so the inline provider-settings row is gone and only the way in is on screen.
    settings_window: OnceCell<Retained<NSWindow>>,
    /// The modal's base-URL field: the endpoint its Save button persists for this workspace.
    settings_base_url_field: OnceCell<Retained<NSTextField>>,
    /// The modal's model field: the model name its Save button persists for this workspace.
    settings_model_field: OnceCell<Retained<NSTextField>>,
    cancel_button: OnceCell<Retained<NSButton>>,
    /// The thread sidebar's buttons, one per session directory, repainted whenever
    /// the session list changes: a new session is minted or one is re-opened.
    session_buttons: RefCell<Vec<Retained<NSButton>>>,
    drain_timer: OnceCell<Retained<NSTimer>>,
}

define_class!(
    // SAFETY:
    // - The superclass NSObject does not have any subclassing requirements.
    // - `AppDelegate` does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct AppDelegate;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: `NSApplicationDelegate` has no safety requirements.
    unsafe impl NSApplicationDelegate for AppDelegate {
        // SAFETY: The signature is correct.
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            // This launch's directory is the workspace the agent takes on, so the
            // transcript replay and the thread sidebar below read it from here.
            self.ivars().state.borrow_mut().workspace = std::env::current_dir().ok();

            build_window(self);
            replay_prior_session(self);
            rebuild_session_sidebar(self);
            start_agent(self);
        }

        // SAFETY: The signature is correct.
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            // Quitting means shutdown: ask the agent to exit cleanly.
            if let Some(handle) = &self.ivars().state.borrow().agent {
                handle.shutdown();
            }
        }
    }

    // SAFETY: `NSWindowDelegate` has no safety requirements.
    unsafe impl NSWindowDelegate for AppDelegate {
        // SAFETY: The signature is correct.
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            // Quit the application when the window is closed.
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    impl AppDelegate {
        /// The prompt field or the Send button fired: start a turn.
        // SAFETY: The signature is correct.
        #[unsafe(method(submitPrompt:))]
        fn submit_prompt(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let Some(field) = ivars.prompt_field.get() else {
                return;
            };

            let prompt = field.stringValue().to_string().trim().to_string();
            if prompt.is_empty() {
                return;
            }

            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => {
                    handle.start_turn(&prompt);
                    field.setStringValue(ns_string!(""));
                }
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Cancel button fired: abandon the turn that is streaming.
        // SAFETY: The signature is correct.
        #[unsafe(method(cancelTurn:))]
        fn cancel_turn(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => match state.streaming_turn {
                    // Cancelling is the operator taking the wheel back: the window stops
                    // answering cards on its own from here on.
                    Some(turn_id) => {
                        state.auto = false;
                        handle.cancel(turn_id);
                    },
                    None => state.status = Some("no turn is running".to_string()),
                },
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }
        /// The Build button fired: start one turn framed as a plan against the saved direction.
        //
        // The agent is asked to read `.pi/direction.md` and to surface each next step
        // through the `propose_task` tool rather than building anything itself, so the
        // flow ends in the same Accept/Decline card every other proposal raises: Accept
        // runs the accepted step in a fresh context, and the files that turn changed land
        // on the status line.
        // SAFETY: The delegate implements `buildWorkspace:`.
        #[unsafe(method(buildWorkspace:))]
        fn build_workspace(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => handle.start_turn(&build::prompt()),
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Maintain button fired: start one turn framed as a workspace review.
        //
        // The agent is asked to look for defects and to surface each fix through the
        // `propose_task` tool rather than editing anything itself, so the flow ends in
        // the same Accept/Decline card every other proposal raises: Accept runs the
        // accepted fix in a fresh context, and the files that turn changed land on the
        // status line.
        // SAFETY: The signature is correct.
        #[unsafe(method(maintainWorkspace:))]
        fn maintain_workspace(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => handle.start_turn(&maintain::prompt()),
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Auto button fired: start one auto-framed turn and let the window answer
        // its cards.
        //
        // The turn is framed like the Build turn — plan the next step against the saved
        // direction and surface it through `propose_task` — but pressing Auto also sets the
        // auto flag, so `drain_updates` accepts the proposal and answers every gated call
        // itself, with no operator press in between. The flag is cleared by a failed turn,
        // a cancelled turn, a Cancel press, a session switch, or a workspace switch.
        // SAFETY: The delegate implements `autoFlow:`.
        #[unsafe(method(autoFlow:))]
        fn auto_turn(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => {
                    state.auto = true;
                    handle.start_turn(&auto::prompt());
                }
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The New session button fired: the agent closes the session log this
        /// launch was appending to, mints a fresh one, and reports it back as
        /// `session_started`, which clears the transcript.
        // SAFETY: The signature is correct.
        #[unsafe(method(newSession:))]
        fn new_session(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => handle.new_session(),
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Open workspace… button fired: pick a directory and take it on.
        ///
        /// The panel offers directories only. The pick replaces the workspace this agent
        /// works in: `switch_workspace` shuts the current child down, respawns it in the
        /// chosen directory, and clears what the old workspace was showing. Anything but an
        /// explicit OK leaves the current workspace untouched.
        // SAFETY: The delegate implements `openWorkspace:`.
        #[unsafe(method(openWorkspace:))]
        fn open_workspace(&self, _sender: &AnyObject) {
            let mtm = self.mtm();

            // A shared open panel, limited to directories below.
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setAllowsMultipleSelection(false);

            // The panel runs modally, so the operator's answer arrives before the
            // choice is acted on: anything but an explicit OK leaves things alone.
            // `runModal` is declared on `NSSavePanel`, which `NSOpenPanel` inherits: the
            // message goes to the panel either way.
            let response: NSModalResponse = unsafe { msg_send![&*panel, runModal] };
            if response != NSModalResponseOK {
                return;
            }

            // One directory was chosen, and its URL carries the path to it.
            let Some(url) = panel.URLs().firstObject() else {
                self.ivars().state.borrow_mut().status = Some("no workspace chosen".to_string());
                return;
            };
            let Some(path) = url.path() else {
                self.ivars().state.borrow_mut().status = Some("the chosen directory has no path".to_string());
                return;
            };

            switch_workspace(self, &PathBuf::from(path.to_string()));
        }

        /// A thread-sidebar button fired: re-open that session. The agent closes the log
        /// it is appending to, re-opens the chosen session's log, replays its recorded events
        /// into its conversation history, and answers with `session_started` naming that
        /// session, which repaints the transcript from that session's own log.
        // SAFETY: The delegate implements `openSession:`.
        #[unsafe(method(openSession:))]
        fn open_session(&self, sender: &AnyObject) {
            let ivars = self.ivars();

            // The sender is the sidebar button that fired this action, and its title
            // is the session id it was created with.
            let Some(button) = sender.downcast_ref::<NSButton>() else {
                return;
            };
            let session_id = button.title().to_string();
            if session_id.is_empty() {
                return;
            }

            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => handle.open_session(&session_id),
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Save direction button fired: persist the direction field's text as the
        /// workspace direction. The agent writes `.pi/direction.md` and reports the saved
        /// direction back as `direction`, which lands on the transcript's direction row;
        /// every later turn's system prompt carries it.
        // SAFETY: The signature is correct.
        #[unsafe(method(saveDirection:))]
        fn save_direction(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let Some(field) = ivars.direction_field.get() else {
                return;
            };

            let text = field.stringValue().to_string().trim().to_string();
            if text.is_empty() {
                return;
            }

            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => {
                    handle.set_direction(&text);
                    field.setStringValue(ns_string!(""));
                }
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// The Settings… button fired: open the provider-settings modal.
        //
        // The modal runs on the main thread's modal loop, so the operator answers it before
        // anything else happens: Save persists the pair and ends the session with OK, Cancel ends
        // it with Cancel and leaves both settings as they were.
        // SAFETY: The delegate implements `openSettings:`.
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let Some(window) = ivars.settings_window.get() else {
                return;
            };

            // The modal loop runs here: this returns only once the operator answered it.
            let response: NSModalResponse = NSApplication::sharedApplication(self.mtm()).runModalForWindow(window);

            // A saved pair comes back from the agent as `config`, which repaints the provider row;
            // a cancelled one changes nothing, so the status line says so rather than leaving the
            // operator wondering whether the modal did anything.
            if response == NSModalResponseCancel {
                ivars.state.borrow_mut().status = Some("provider settings unchanged".to_string());
            }
            render(self);
        }

        /// The Cancel button in the provider-settings modal: close it without saving.
        // SAFETY: The delegate implements `cancelSettings:`.
        #[unsafe(method(cancelSettings:))]
        fn cancel_settings(&self, _sender: &AnyObject) {
            close_modal(self, NSModalResponseCancel);
        }

        /// The Save button in the provider-settings modal: persist its base-URL and model fields
        /// as this workspace's provider, then close the modal.
        //
        // The agent writes `.pi/settings.json`, resolves them again, and reports what it settled
        // on as `config`, which lands on the transcript's provider row; every later turn drives
        // those settings. A field left blank is left to the environment, so this sends exactly the
        // `set_settings` request the inline row used to send.
        // SAFETY: The delegate implements `saveSettings:`.
        #[unsafe(method(saveSettings:))]
        fn save_settings(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let (Some(base_url_field), Some(model_field)) = (
                ivars.settings_base_url_field.get(),
                ivars.settings_model_field.get(),
            ) else {
                return;
            };

            let base_url = base_url_field.stringValue().to_string().trim().to_string();
            let model = model_field.stringValue().to_string().trim().to_string();
            if base_url.is_empty() && model.is_empty() {
                // Nothing to send: the modal stays open so the operator can still fill a field.
                ivars.state.borrow_mut().status = Some("no provider settings to save".to_string());
                render(self);
                return;
            }

            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => handle.set_settings(&base_url, &model),
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);

            // The pair is on its way to the agent: the modal's question is answered.
            close_modal(self, NSModalResponseOK);
            render(self);
        }

        /// The terminal field or its Run button fired: send the typed line to the workspace
        /// shell. The agent spawns the shell on the first line, announced by
        /// `terminal_started`, and every batch it draws comes back as `terminal_output`, which
        /// the terminal pane paints. The line is sent with its newline, since a shell runs a
        /// command only once its stdin sees one.
        // SAFETY: The signature is correct.
        #[unsafe(method(sendTerminalInput:))]
        fn send_terminal_input(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let Some(field) = ivars.terminal_field.get() else {
                return;
            };

            // The line exactly as typed: trailing spaces matter to a shell, so only the
            // missing newline is added.
            let line = field.stringValue().to_string();
            if line.is_empty() {
                return;
            }
            let line = if line.ends_with('\n') { line } else { format!("{line}\n") };

            let mut state = ivars.state.borrow_mut();
            match state.agent.clone() {
                Some(handle) => {
                    handle.terminal_input(&line);
                    field.setStringValue(ns_string!(""));
                }
                None => state.status = Some("the agent process is not running".to_string()),
            }
            drop(state);
            render(self);
        }

        /// Drain the agent's updates off the channel and repaint what changed.
        // SAFETY: The signature is correct.
        #[unsafe(method(drainUpdates:))]
        fn drain_updates(&self, _timer: &NSTimer) {
            let ivars = self.ivars();
            let Some(receiver) = ivars.state.borrow_mut().updates.take() else {
                return;
            };

            let mut changed = false;
            let mut disconnected = false;
            // Nothing to ask about out here: every question the agent raises is answered
            // on its own Decision Card in the transcript, pressed by the operator.
            // Whether a session switch happened and the sidebar must be repainted.
            let mut session_changed = false;
            loop {
                match receiver.try_recv() {
                    Ok(agent::Update::Event(event)) => {
                        let mut state = ivars.state.borrow_mut();
                        match &event {
                            // A session switch repaints from that session's own recorded log:
                            // re-opening a past session brings its transcript back, and a
                            // fresh session's log holds nothing but its boundary, so the
                            // transcript starts from an empty one.
                            Event::SessionStarted { session_id } => {
                                state.transcript = transcript::Transcript::default();
                                // A switch shows a different transcript, not a grown one: the pane is
                                // loaded from scratch, which is also what scrolls it to its newest row.
                                state.painted = markdown::Painted::default();
                                state.streaming_turn = None;
                                // A session switch shows another conversation: nothing it
                                // proposes belongs to this auto loop.
                                state.auto = false;
                                // The workspace this child works in, which is not necessarily the
                                // directory this process was launched in.
                                if let Some(root) = state.workspace.clone() {
                                    session::replay_session(&root, session_id, &mut state.transcript);
                                }
                                session_changed = true;
                            }
                            // The turn just begun is what the Cancel button abandons.
                            Event::TurnStarted { turn_id, .. } => {
                                state.streaming_turn = Some(*turn_id);
                                state.transcript.apply(&event);
                            }
                            // Whatever ends the turn retires the Cancel button, and a turn
                            // that failed or was abandoned ends the auto loop as well: a turn
                            // that completed leaves the flag on, so the step it started is
                            // followed by the next proposal the agent surfaces.
                            Event::TurnCompleted { .. } => {
                                state.streaming_turn = None;
                                state.transcript.apply(&event);
                            }
                            Event::TurnFailed { .. } | Event::TurnCancelled { .. } => {
                                state.streaming_turn = None;
                                state.auto = false;
                                state.transcript.apply(&event);
                            }
                            // The card the agent waits on: recorded on the transcript first, so
                            // a repaint shows what was chosen rather than buttons that can be
                            // pressed again, then answered.
                            Event::ApprovalRequest { call_id, .. } => {
                                state.transcript.apply(&event);
                                // Auto mode answers the card itself: the call is allowed and
                                // the agent is told, with no operator press.
                                if state.auto && state.transcript.decide_approval(call_id, true) {
                                    if let Some(handle) = state.agent.clone() {
                                        handle.answer_approval(call_id, true);
                                    }
                                }
                            }
                            // The proposal the agent raised: the same card, accepted the same
                            // way here — the window is what the Accept button would be.
                            Event::Proposal { turn_id, title, description } => {
                                state.transcript.apply(&event);
                                if state.auto && state.transcript.decide_proposal(*turn_id, title, description, true) {
                                    // Accepting runs the step in a fresh context, exactly as
                                    // the Accept button does.
                                    if let Some(handle) = state.agent.clone() {
                                        handle.start_task(title, description);
                                    }
                                }
                            }
                            // A destructive tool waits on its Allow/Deny card, and the
                            // proposal on its Accept/Decline one: both fold into the
                            // transcript, which is where the operator answers them.
                            // The turn reported the files it changed: show them as status.
                            Event::FilesChanged { files, .. } => {
                                state.transcript.apply(&event);
                                state.status = Some(if files.is_empty() {
                                    "no files changed".to_string()
                                } else {
                                    format!("changed files: {}", files.join(", "))
                                });
                            }

                            // The workspace terminal's own traffic: the shell is running,
                            // its rendered screen has changed, or it is gone. None of these
                            // are transcript rows — the screen belongs to the terminal pane,
                            // which `render` catches up with from `state.terminal_batch`.
                            Event::TerminalStarted => {
                                state.status = Some("terminal started".to_string());
                            }
                            Event::TerminalOutput { text } => {
                                state.terminal_batch = Some(text.clone());
                            }
                            Event::TerminalExited { code } => {
                                state.status = Some(format!("terminal exited ({code})"));
                            }

                            _ => state.transcript.apply(&event),
                        }
                        changed = true;
                    }
                    Ok(agent::Update::Exited(status)) => {
                        ivars.state.borrow_mut().status = Some(format!("agent exited: {status}"));
                        changed = true;
                    }
                    Ok(agent::Update::Failed(message)) => {
                        ivars.state.borrow_mut().status = Some(message);
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // The agent is gone: nothing more will arrive.
                        disconnected = true;
                        break;
                    }
                }
            }

            if disconnected {
                ivars.state.borrow_mut().updates = None;
            } else {
                ivars.state.borrow_mut().updates = Some(receiver);
            }

            if changed {
                render(self);
            }

            // The session list changed: repaint the thread sidebar.
            if session_changed {
                rebuild_session_sidebar(self);
            }
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars::default());
        // SAFETY: The signature of `NSObject`'s `init` method is correct.
        unsafe { msg_send![super(this), init] }
    }
}

// SAFETY: `WKScriptMessageHandler` has no additional safety requirements: the delegate is
// `MainThreadOnly`, and the message body is only read here.
unsafe impl WKScriptMessageHandler for AppDelegate {
    // SAFETY: The signature is correct.
    unsafe fn userContentController_didReceiveScriptMessage(
        &self,
        _controller: &WKUserContentController,
        message: &WKScriptMessage,
    ) {
        answer_decision_card(self, message);
    }
}

/// The name the pane's Decision Card buttons post to: `window.webkit.messageHandlers.<name>`.
const DECISION_HANDLER: &str = "decision";

/// One Decision Card button fired: record the operator's answer on that card, then forward
/// it to the agent the card is gating.
///
/// A card that is no longer pending — already answered, or one this transcript never showed —
/// is left alone, so a second press cannot start a second turn or answer a tool call twice.
fn answer_decision_card(delegate: &AppDelegate, message: &WKScriptMessage) {
    // The pane posts one JSON object as a string.
    // SAFETY: The message body is an object this process posted from the pane's own page.
    let Ok(body) = unsafe { message.body() }.downcast::<NSString>() else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body.to_string()) else {
        return;
    };

    let field = |name: &str| value.get(name).and_then(|value| value.as_str()).unwrap_or_default().to_string();
    let choice = field("choice");
    let ivars = delegate.ivars();

    match field("kind").as_str() {
        "proposal" => {
            let turn_id = value.get("turn_id").and_then(|turn_id| turn_id.as_u64()).unwrap_or_default();
            let (title, description) = (field("title"), field("description"));
            let accepted = choice == "accept";

            // The card records the answer before the agent is told, so a repaint cannot
            // hand the operator the same buttons again.
            if !ivars.state.borrow_mut().transcript.decide_proposal(turn_id, &title, &description, accepted) {
                return;
            }

            match ivars.state.borrow().agent.clone() {
                // Accept starts a fresh-context turn running the task.
                Some(handle) if accepted => handle.start_task(&title, &description),
                // Decline changes nothing: the agent is not waiting on it.
                Some(_) => ivars.state.borrow_mut().status = Some(format!("declined proposal: {title}")),
                None => {}
            }
        }
        "approval" => {
            let call_id = field("call_id");
            let allowed = choice == "allow";

            if !ivars.state.borrow_mut().transcript.decide_approval(&call_id, allowed) {
                return;
            }

            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.answer_approval(&call_id, allowed);
            }
        }
        _ => return,
    }

    render(delegate);
}
/// Build the window and its widgets, then show it.
fn build_window(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    // SAFETY: The signature of `NSWindow`'s initializer is correct.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(760.0, 760.0)),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: The window is kept alive by the delegate, not by an autoclose.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(ns_string!("Pi agent"));
    window.center();

    let content = window.contentView().expect("window must have content view");

    // The transcript pane: a web view that scrolls on its own, showing every row.
    // Assistant text arrives as markdown-rendered HTML from `gui::markdown`, and the
    // Decision Card buttons post their choice back through the handler registered on this
    // view's content controller, which is why the view needs a configuration of its own.
    // SAFETY: The signature of `WKWebViewConfiguration`'s `new` method is correct.
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
    // SAFETY: `userContentController` hands back the configuration's own controller.
    let controller = unsafe { configuration.userContentController() };
    // SAFETY: The delegate implements `userContentController:didReceiveScriptMessage:`, and
    // `DECISION_HANDLER` is the name the pane's buttons post to as
    // `window.webkit.messageHandlers.decision`.
    unsafe {
        controller.addScriptMessageHandler_name(
            ProtocolObject::from_ref(delegate),
            &NSString::from_str(DECISION_HANDLER),
        );
    };
    // Shortened on the left for the thread sidebar, and below by the terminal pane and the
    // terminal and direction rows, so nothing overlaps: the provider settings moved into the
    // modal `Settings…` opens, leaving this column with room to spare below the direction row.
    // SAFETY: The signature of `WKWebView`'s designated initializer is correct.
    let transcript_view = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 304.0), NSSize::new(560.0, 432.0)),
            &configuration,
        )
    };
    transcript_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    content.addSubview(&transcript_view);

    // The terminal pane: a second web view under the transcript, showing the workspace
    // shell's rendered screen. `gui::terminal` escapes each `terminal_output` batch into
    // monospace HTML, so the pane carries no scripts of its own and shell output can never
    // run here. It needs no message handler: the operator types with the field below it.
    // SAFETY: The signature of `WKWebView`'s designated initializer is correct.
    let terminal_view = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(mtm),
            NSRect::new(NSPoint::new(200.0, 134.0), NSSize::new(560.0, 162.0)),
            &configuration,
        )
    };
    terminal_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    content.addSubview(&terminal_view);

    // The status line: empty until the agent has something to report.
    let status_label = NSTextField::labelWithString(ns_string!(""), mtm);
    status_label.setFrame(NSRect::new(NSPoint::new(200.0, 740.0), NSSize::new(548.0, 16.0)));
    status_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&status_label);

    // The workspace picker, above the thread sidebar: the directory this agent works in,
    // replaced by a directory-only `NSOpenPanel` pick. Firing it runs `openWorkspace:`,
    // which respawns the agent in the chosen directory and clears what the old one showed.
    // SAFETY: The delegate implements `openWorkspace:`.
    let picker_target: &AnyObject = delegate;
    let open_workspace_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Open Workspace…"),
            Some(picker_target),
            Some(sel!(openWorkspace:)),
            mtm,
        )
    };
    open_workspace_button.setFrame(NSRect::new(NSPoint::new(8.0, 732.0), NSSize::new(176.0, 24.0)));
    content.addSubview(&open_workspace_button);

    // The thread sidebar's header: one button per session directory sits under it,
    // repainted by `rebuild_session_sidebar` whenever the session list changes.
    let threads_label = NSTextField::labelWithString(ns_string!("Threads"), mtm);
    threads_label.setFrame(NSRect::new(NSPoint::new(12.0, 714.0), NSSize::new(176.0, 16.0)));
    content.addSubview(&threads_label);

    // The prompt field: Enter fires the same action as the Send button.
    let prompt_field = NSTextField::new(mtm);
    prompt_field.setEditable(true);
    prompt_field.setBezeled(true);
    prompt_field.setBordered(true);
    prompt_field.setDrawsBackground(true);
    prompt_field.setPlaceholderString(Some(ns_string!("Ask the agent…")));
    // Narrowed to leave room for the Auto, Build, and Maintain buttons beside it.
    prompt_field.setFrame(NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(176.0, 24.0)));
    prompt_field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    let target: &AnyObject = delegate;
    // SAFETY: The delegate implements `submitPrompt:`.
    unsafe {
        prompt_field.setTarget(Some(target));
        prompt_field.setAction(Some(sel!(submitPrompt:)));
    }
    content.addSubview(&prompt_field);

    // The Send button.
    // SAFETY: The delegate implements `submitPrompt:`.
    let send_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Send"),
            Some(target),
            Some(sel!(submitPrompt:)),
            mtm,
        )
    };
    send_button.setFrame(NSRect::new(NSPoint::new(648.0, 10.0), NSSize::new(100.0, 28.0)));
    content.addSubview(&send_button);

    // The Auto button: start one auto-framed turn and let the window answer its cards.
    // Pressing it sets the auto flag, so `drain_updates` accepts the proposal the agent
    // surfaces and allows its gated calls with no operator press — until a failed turn,
    // a cancelled turn, a Cancel press, a session switch, or a workspace switch clears it.
    // SAFETY: The delegate implements `autoFlow:`.
    let auto_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Auto"),
            Some(target),
            Some(sel!(autoFlow:)),
            mtm,
        )
    };
    auto_button.setFrame(NSRect::new(NSPoint::new(196.0, 10.0), NSSize::new(68.0, 28.0)));
    content.addSubview(&auto_button);

    // The Build button: start one turn framed as a plan against the saved direction.
    // The agent surfaces each step as a task proposal, which renders an Accept/Decline
    // card; Accept runs the step in a fresh context and its changed files land on the
    // status line.
    // SAFETY: The delegate implements `buildWorkspace:`.
    let build_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Build"),
            Some(target),
            Some(sel!(buildWorkspace:)),
            mtm,
        )
    };
    build_button.setFrame(NSRect::new(NSPoint::new(272.0, 10.0), NSSize::new(76.0, 28.0)));
    content.addSubview(&build_button);

    // The Cancel button: enabled only while a turn is streaming, set in render.
    // SAFETY: The delegate implements `cancelTurn:`.
    let cancel_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Cancel"),
            Some(target),
            Some(sel!(cancelTurn:)),
            mtm,
        )
    };
    cancel_button.setFrame(NSRect::new(NSPoint::new(356.0, 10.0), NSSize::new(76.0, 28.0)));
    cancel_button.setEnabled(false);
    content.addSubview(&cancel_button);

    // The Maintain button: start one turn framed as a workspace review. The agent
    // surfaces each fix as a task proposal, which renders an Accept/Decline card;
    // Accept runs the fix in a fresh context and its changed files land on the
    // status line.
    // SAFETY: The delegate implements `maintainWorkspace:`.
    let maintain_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Maintain"),
            Some(target),
            Some(sel!(maintainWorkspace:)),
            mtm,
        )
    };
    maintain_button.setFrame(NSRect::new(NSPoint::new(440.0, 10.0), NSSize::new(92.0, 28.0)));
    content.addSubview(&maintain_button);

    // The New session button: the agent answers with `session_started`, which
    // clears the transcript and starts appending to a fresh session log.
    // SAFETY: The delegate implements `newSession:`.
    let new_session_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("New session"),
            Some(target),
            Some(sel!(newSession:)),
            mtm,
        )
    };
    new_session_button.setFrame(NSRect::new(NSPoint::new(540.0, 10.0), NSSize::new(100.0, 28.0)));
    content.addSubview(&new_session_button);

    // The terminal row: one line typed to the workspace shell, sent by the Run button or by
    // Return. The agent spawns the shell on the first line, announced by `terminal_started`,
    // and every batch it draws comes back as `terminal_output`, painted in the pane above.
    let terminal_field = NSTextField::new(mtm);
    terminal_field.setEditable(true);
    terminal_field.setBezeled(true);
    terminal_field.setBordered(true);
    terminal_field.setDrawsBackground(true);
    terminal_field.setPlaceholderString(Some(ns_string!("Run a command in this workspace's shell…")));
    // Narrowed to leave room for the Run button beside it.
    terminal_field.setFrame(NSRect::new(NSPoint::new(12.0, 42.0), NSSize::new(556.0, 24.0)));
    terminal_field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    // SAFETY: The delegate implements `sendTerminalInput:`.
    unsafe {
        terminal_field.setTarget(Some(target));
        terminal_field.setAction(Some(sel!(sendTerminalInput:)));
    }
    content.addSubview(&terminal_field);

    // The Run button: the typed line goes to the shell as `terminal_input`.
    // SAFETY: The delegate implements `sendTerminalInput:`.
    let run_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Run"),
            Some(target),
            Some(sel!(sendTerminalInput:)),
            mtm,
        )
    };
    run_button.setFrame(NSRect::new(NSPoint::new(580.0, 40.0), NSSize::new(172.0, 28.0)));
    content.addSubview(&run_button);

    // The direction row: the workspace's standing instructions, edited here and saved
    // above the terminal row. Save fires `saveDirection:`, which sends `set_direction`.
    let direction_field = NSTextField::new(mtm);
    direction_field.setEditable(true);
    direction_field.setBezeled(true);
    direction_field.setBordered(true);
    direction_field.setDrawsBackground(true);
    direction_field.setPlaceholderString(Some(ns_string!("Direction for this workspace (saved to .pi/direction.md)")));
    direction_field.setFrame(NSRect::new(NSPoint::new(12.0, 74.0), NSSize::new(620.0, 24.0)));
    direction_field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    // SAFETY: The delegate implements `saveDirection:`.
    unsafe {
        direction_field.setTarget(Some(target));
        direction_field.setAction(Some(sel!(saveDirection:)));
    }
    content.addSubview(&direction_field);

    // The Save direction button: the agent answers with `direction`, which repaints the
    // transcript's direction row.
    // SAFETY: The delegate implements `saveDirection:`.
    let save_direction_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Save direction"),
            Some(target),
            Some(sel!(saveDirection:)),
            mtm,
        )
    };
    save_direction_button.setFrame(NSRect::new(NSPoint::new(640.0, 72.0), NSSize::new(108.0, 28.0)));
    content.addSubview(&save_direction_button);

    // The Settings… button, above the Save direction button: the provider settings are no longer
    // edited inline here, so the window carries the way in rather than the endpoint and model.
    // Firing it runs `openSettings:`, which shows the modal window and blocks on the operator.
    // SAFETY: The delegate implements `openSettings:`.
    let settings_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Settings…"),
            Some(target),
            Some(sel!(openSettings:)),
            mtm,
        )
    };
    settings_button.setFrame(NSRect::new(NSPoint::new(640.0, 104.0), NSSize::new(108.0, 28.0)));
    content.addSubview(&settings_button);

    // The provider-settings modal: built here but never added to this window's content view, so
    // it stays offscreen until `Settings…` runs it modally.
    let settings_window = build_settings_window(delegate);
    ivars.settings_window.set(settings_window).expect("the settings window is stored once");
    // Keep the window alive and let closing it quit the app.
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    window.makeKeyAndOrderFront(None);
    ivars.window.set(window).expect("the window is stored once");
    ivars.transcript_view.set(transcript_view).expect("the transcript view is stored once");
    ivars.terminal_view.set(terminal_view).expect("the terminal view is stored once");
    ivars.status_label.set(status_label).expect("the status label is stored once");
    ivars.prompt_field.set(prompt_field).expect("the prompt field is stored once");
    ivars.terminal_field.set(terminal_field).expect("the terminal field is stored once");
    ivars.direction_field.set(direction_field).expect("the direction field is stored once");
    ivars.cancel_button.set(cancel_button).expect("the cancel button is stored once");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // Activating is required when launching unbundled (as is done with Cargo).
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Build the provider-settings modal: a titled window holding this workspace's endpoint and
/// model, with Cancel and Save beside it. Nothing is added to it here — `Settings…` runs it
/// modally with `runModalForWindow:`, and its buttons close the modal session.
///
/// The window is an `NSWindow` rather than an `NSPanel` because the AppKit bindings expose only
/// `NSPanel`'s own methods: `setTitle`, `contentView`, and `center` would all have to go through
/// `msg_send!`. `runModalForWindow:` takes an `NSWindow`, so the modal is the same window class
/// the main window already is, and every call stays typed.
fn build_settings_window(delegate: &AppDelegate) -> Retained<NSWindow> {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    // SAFETY: The signature of `NSWindow`'s designated initializer is correct.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(420.0, 112.0)),
            // Titled only: the modal is answered by its own Save and Cancel buttons, so there is
            // nothing to close, minimise, or resize around them.
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: The window is kept alive by the delegate, not by an autoclose.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(ns_string!("Provider settings"));
    window.center();

    let content = window.contentView().expect("the settings window must have content view");
    let target: &AnyObject = delegate;

    // The endpoint, saved to `.pi/settings.json` alongside the model.
    let base_url_field = NSTextField::new(mtm);
    base_url_field.setEditable(true);
    base_url_field.setBezeled(true);
    base_url_field.setBordered(true);
    base_url_field.setDrawsBackground(true);
    base_url_field.setPlaceholderString(Some(ns_string!("Provider base URL (saved to .pi/settings.json)")));
    base_url_field.setFrame(NSRect::new(NSPoint::new(16.0, 76.0), NSSize::new(388.0, 24.0)));
    content.addSubview(&base_url_field);

    // The model, under the endpoint.
    let model_field = NSTextField::new(mtm);
    model_field.setEditable(true);
    model_field.setBezeled(true);
    model_field.setBordered(true);
    model_field.setDrawsBackground(true);
    model_field.setPlaceholderString(Some(ns_string!("Model")));
    model_field.setFrame(NSRect::new(NSPoint::new(16.0, 44.0), NSSize::new(388.0, 24.0)));
    content.addSubview(&model_field);

    // Cancel: the modal closes and neither setting is touched.
    // SAFETY: The delegate implements `cancelSettings:`.
    let cancel_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Cancel"),
            Some(target),
            Some(sel!(cancelSettings:)),
            mtm,
        )
    };
    cancel_button.setFrame(NSRect::new(NSPoint::new(152.0, 8.0), NSSize::new(120.0, 28.0)));
    content.addSubview(&cancel_button);

    // Save: both fields go to the agent in one `set_settings` request, exactly as the inline row
    // sent them, and the modal closes with the operator's answer.
    // SAFETY: The delegate implements `saveSettings:`.
    let save_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Save"),
            Some(target),
            Some(sel!(saveSettings:)),
            mtm,
        )
    };
    save_button.setFrame(NSRect::new(NSPoint::new(284.0, 8.0), NSSize::new(120.0, 28.0)));
    content.addSubview(&save_button);

    // The fields belong to the modal, and a workspace switch clears them like it clears the
    // direction and the half-typed shell line.
    ivars.settings_base_url_field.set(base_url_field).expect("the modal's base URL field is stored once");
    ivars.settings_model_field.set(model_field).expect("the modal's model field is stored once");

    window
}

/// End the modal session `Settings…` started, with the operator's answer.
fn close_modal(delegate: &AppDelegate, response: NSModalResponse) {
    let app = NSApplication::sharedApplication(delegate.mtm());
    // SAFETY: The signature of `stopModalWithCode:` is correct, and `NSModalResponse` is the
    // integer code that ends the modal session `runModalForWindow:` is running.
    app.stopModalWithCode(response);
}

/// Repaint the transcript from the most recent session's recorded events in the workspace
/// the agent works in, the same log `agent-core` resumes from, so the window continues
/// the prior chat in that workspace.
fn replay_prior_session(delegate: &AppDelegate) {
    let root = delegate.ivars().state.borrow().workspace.clone();

    if let Some(root) = root {
        session::replay_latest(&root, &mut delegate.ivars().state.borrow_mut().transcript);
    }
}

/// Repaint the thread sidebar: one button per session directory, newest first, each
/// labeled with its session id. Firing one sends `open_session`, and the agent answers
/// with `session_started`, which repaints the transcript from that session's log.
fn rebuild_session_sidebar(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    // Take down the buttons of the previous listing.
    for button in ivars.session_buttons.borrow_mut().drain(..) {
        button.removeFromSuperview();
    }

    let Some(content) = ivars.window.get().and_then(|window| window.contentView()) else {
        return;
    };
    // The workspace the agent works in: its session directories are what this lists.
    let Some(root) = ivars.state.borrow().workspace.clone() else {
        return;
    };

    let target: &AnyObject = delegate;
    // The first thread button sits under the sidebar's header, which moved up with the window.
    let mut y = 684.0;
    for session_id in session::list_sessions(&root) {
        // SAFETY: The signature of `NSButton`'s factory method is correct.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(&session_id), Some(target), Some(sel!(openSession:)), mtm)
        };
        button.setFrame(NSRect::new(NSPoint::new(8.0, y), NSSize::new(176.0, 26.0)));
        content.addSubview(&button);
        ivars.session_buttons.borrow_mut().push(button);
        y -= 30.0;
    }
}

/// Spawn the agent child process and start draining its updates.
fn start_agent(delegate: &AppDelegate) {
    let ivars = delegate.ivars();

    match agent::resolve_binary() {
        None => ivars.state.borrow_mut().status = Some(agent::MISSING_BINARY.to_string()),
        Some(binary) => {
            let (updates, received) = channel::<agent::Update>();
            match agent::start(&binary, updates) {
                Ok(handle) => {
                    let mut state = ivars.state.borrow_mut();
                    // Started in the launch's directory, which is the workspace it works in.
                    state.workspace = std::env::current_dir().ok();
                    state.agent = Some(handle);
                    state.updates = Some(received);
                }
                Err(error) => ivars.state.borrow_mut().status = Some(error),
            }
        }
    }

    // SAFETY: The delegate implements `drainUpdates:`.
    let timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            DRAIN_INTERVAL,
            delegate,
            sel!(drainUpdates:),
            None,
            true,
        )
    };
    ivars.drain_timer.set(timer).expect("the drain timer is scheduled once");

    render(delegate);
}

/// Take on another workspace: shut down the agent child that was working in the old one,
/// respawn it in `root`, and clear everything the old workspace was showing before the
/// window is repainted — the transcript, the painted pane, the streaming turn, the thread
/// sidebar, and the direction and provider-settings fields.
///
/// The respawn is a new child rather than a request: `root` is the working directory every
/// tool path and every `.pi/` session directory resolves against, so the agent needs no way
/// to reinterpret its own workspace mid-launch.
fn switch_workspace(delegate: &AppDelegate, root: &Path) {
    let ivars = delegate.ivars();

    // The old child is asked to exit cleanly. Its pending updates are dropped with the
    // receiver replaced below, so nothing it reports late lands in the new window.
    if let Some(handle) = ivars.state.borrow().agent.clone() {
        handle.shutdown();
    }

    let binary = match agent::resolve_binary() {
        Some(binary) => binary,
        None => {
            let mut state = ivars.state.borrow_mut();
            state.agent = None;
            state.status = Some(agent::MISSING_BINARY.to_string());
            drop(state);
            render(delegate);
            return;
        }
    };

    let (updates, received) = channel::<agent::Update>();
    let started = agent::start_in(&binary, root, updates);

    let mut state = ivars.state.borrow_mut();
    match started {
        Ok(handle) => {
            state.agent = Some(handle);
            state.workspace = Some(root.to_path_buf());
            // Nothing is left to drain from the child that just went away.
            state.updates = Some(received);
            state.streaming_turn = None;
            // Another workspace is another loop: nothing carries over from the one that
            // just went away.
            state.auto = false;
            state.transcript = transcript::Transcript::default();
            // A new workspace shows a different transcript, not a grown one: the pane is
            // loaded from scratch, which is also what scrolls it to its newest row.
            state.painted = markdown::Painted::default();
            // The new workspace's shell is a different shell: the terminal pane is loaded
            // from scratch on its first batch rather than patched with the old screen.
            state.terminal_painted = terminal::Painted::default();
            state.terminal_batch = None;
            state.status = Some(format!("opened workspace: {}", root.display()));
        }
        Err(error) => {
            state.agent = None;
            // The child that just went away has nothing left to report into this window.
            state.updates = None;
            state.status = Some(error);
            drop(state);
            render(delegate);
            return;
        }
    }
    drop(state);

    // The direction, the provider settings, and any half-typed shell line belong to the
    // workspace that just went away: cleared here so none of them lands in the new one.
    for field in [
        ivars.direction_field.get(),
        ivars.settings_base_url_field.get(),
        ivars.settings_model_field.get(),
        ivars.terminal_field.get(),
    ] {
        if let Some(field) = field {
            field.setStringValue(ns_string!(""));
        }
    }

    // The new workspace's own threads, and the transcript its most recent session recorded —
    // exactly what a launch started in this directory would show.
    rebuild_session_sidebar(delegate);
    replay_prior_session(delegate);
    render(delegate);
}

/// Repaint the transcript pane, the terminal pane, and the status line from the current
/// state.
fn render(delegate: &AppDelegate) {
    let ivars = delegate.ivars();

    if let Some(view) = ivars.transcript_view.get() {
        let mut state = ivars.state.borrow_mut();
        paint_pane(view, &mut state);
    }

    // The terminal pane catches up with the batch the shell last drew; a screen that did not
    // change asks it for nothing, so this is safe to call on every drain.
    if let Some(view) = ivars.terminal_view.get() {
        let mut state = ivars.state.borrow_mut();
        paint_terminal_pane(view, &mut state);
    }

    let state = ivars.state.borrow();

    if let Some(label) = ivars.status_label.get() {
        label.setStringValue(&NSString::from_str(state.status.as_deref().unwrap_or("")));
    }

    // The Cancel button lives only while a turn is streaming.
    if let Some(button) = ivars.cancel_button.get() {
        button.setEnabled(state.streaming_turn.is_some());
    }
}

/// Catch the transcript pane up with the transcript: patch only the rows that changed and the
/// rows that arrived into the document it already holds, or load the whole document when the
/// pane cannot be patched (nothing loaded yet, or the transcript shrank under it).
///
/// The incremental path is what keeps a pending Decision Card's buttons enabled and the
/// operator's scroll position where they left it: a row nothing happened to is not sent to the
/// pane at all, and the pane sticks to the bottom only if it was already there.
fn paint_pane(view: &Retained<WKWebView>, state: &mut UiState) {
    match markdown::update(&mut state.painted, state.transcript.rows()) {
        markdown::Update::Load(document) => {
            // SAFETY: The signature of `loadHTMLString:baseURL:` is correct.
            unsafe { view.loadHTMLString_baseURL(&NSString::from_str(&document), None) };
        }
        markdown::Update::Patch { appends, replacements } => {
            // Nothing changed: the pane keeps what it is showing, scroll position included.
            if appends.is_empty() && replacements.is_empty() {
                return;
            }

            // The document is still on its way: nothing is painted yet, and the next drain
            // patches everything that piled up while it loaded.
            // SAFETY: The signature of `isLoading` is correct.
            if unsafe { view.isLoading() } {
                return;
            }

            let script = markdown::patch_script(&appends, &replacements);
            // SAFETY: The signature of `evaluateJavaScript:completionHandler:` is correct, and a
            // null completion handler is a valid "no result wanted" answer.
            unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
        }
    }
}

/// Catch the terminal pane up with the screen the shell last drew: load the whole document on
/// the first batch, replace the screen's contents when a later batch differs, and ask for
/// nothing when the screen is what the pane already shows — a shell that redraws the same rows
/// (a prompt blinking, say) never disturbs the operator's scroll position.
fn paint_terminal_pane(view: &Retained<WKWebView>, state: &mut UiState) {
    // The batch the shell last drew: until one arrives there is no screen to paint.
    let batch = match state.terminal_batch.as_deref() {
        Some(batch) => batch.to_string(),
        None => return,
    };

    match terminal::update(&mut state.terminal_painted, &batch) {
        terminal::Update::Load(document) => {
            // SAFETY: The signature of `loadHTMLString:baseURL:` is correct.
            unsafe { view.loadHTMLString_baseURL(&NSString::from_str(&document), None) };
        }
        terminal::Update::Patch { html } => {
            // The document is still on its way: nothing is painted yet, and the next drain
            // patches whatever arrived while it loaded.
            // SAFETY: The signature of `isLoading` is correct.
            if unsafe { view.isLoading() } {
                return;
            }

            let script = terminal::patch_script(&html);
            // SAFETY: The signature of `evaluateJavaScript:completionHandler:` is correct, and a
            // null completion handler is a valid "no result wanted" answer.
            unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
        }
        terminal::Update::Nothing => {},
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_render_one_per_line_in_arrival_order() {
        let rows = [
            transcript::Row::Prompt("write a note".to_string()),
            transcript::Row::ToolCall {
                name: "write".to_string(),
                input: r#"{"path":"notes.txt"}"#.to_string(),
            },
            transcript::Row::ToolResult {
                name: "write".to_string(),
                output: "wrote 16 bytes".to_string(),
            },
            transcript::Row::Assistant("done".to_string()),
            transcript::Row::Failure { error: "endpoint returned status 500".to_string() },
            transcript::Row::Cancelled,
        ];

        assert_eq!(
            markdown::rows_text(&rows),
            concat!(
                "» write a note\n",
                "tool_call write {\"path\":\"notes.txt\"}\n",
                "tool_result write wrote 16 bytes\n",
                "done\n",
                "turn_failed endpoint returned status 500\n",
                "turn_cancelled",
            )
        );
    }

    /// The rows one recorded turn produces: the prompt, the read tool's line and its
    /// result, and the closing assistant message — what the window shows after one
    /// completed turn against the fixtures in `fixtures/read_turn`.
    #[test]
    fn a_completed_read_turn_shows_the_prompt_the_tool_line_and_the_message() {
        let rows = [
            transcript::Row::Prompt("read the file and summarise it".to_string()),
            transcript::Row::ToolCall {
                name: "read".to_string(),
                input: r#"{"path":"verification-input.txt"}"#.to_string(),
            },
            transcript::Row::ToolResult {
                name: "read".to_string(),
                output: "pi verification fixture\nline two: the harness reads then writes\nline three: end of fixture\n".to_string(),
            },
            transcript::Row::Assistant("The fixture says the harness reads then writes.".to_string()),
        ];

        let rendered = markdown::rows_text(&rows);
        assert!(rendered.starts_with("» read the file and summarise it\n"), "missing prompt row: {rendered}");
        assert!(rendered.contains("tool_call read {\"path\":\"verification-input.txt\"}\n"), "missing tool row: {rendered}");
        assert!(rendered.ends_with("The fixture says the harness reads then writes."), "missing assistant row: {rendered}");
    }

    /// The window shows which provider it is talking to: the agent's `config` event becomes one
    /// visible transcript row naming the endpoint and the model the turns drive.
    #[test]
    fn a_config_event_renders_the_endpoint_and_model() {
        let mut transcript = transcript::Transcript::default();

        transcript.apply(&Event::Config {
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            model: "strata-local".to_string(),
        });

        let rendered = markdown::rows_text(transcript.rows());
        assert!(rendered.contains("http://127.0.0.1:8080/v1"), "the row must show the endpoint: {rendered}");
        assert!(rendered.contains("strata-local"), "the row must show the model: {rendered}");
    }
}
