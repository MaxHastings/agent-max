//! The windowed GUI: one `WKWebView` filling the window, fed by the `agent-core` child process.
//!
//! The window is a single full-surface web view loading one embedded shell document
//! ([`shell_document`]): a thread sidebar on the left, the transcript column in the middle, and
//! the composer row along the bottom. No native button, field, or label sits in it any more —
//! every control in the shell posts its action back through the same `WKScriptMessageHandler`
//! the Decision Cards already used, and the delegate turns that one message into the same
//! protocol requests it always sent (`start_turn`, `cancel`, `new_session`, `open_session`,
//! `answer_approval`, `start_task`).
//!
//! A thread sidebar entry re-opens that session: the agent re-opens its log, replays it into the
//! conversation, and answers `session_started`, which repaints the transcript column from that
//! session's own recorded events. The transcript column is what `gui::markdown` renders —
//! streamed assistant text as markdown, tool rows as collapsible cards, diffs as tinted review
//! blocks, and each gated call or proposal as its own Decision Card — loaded into the shell once
//! and patched row by row afterwards, so a streaming reply never disturbs a pending card.
//!
//! A destructive tool call is gated per call, and a task proposal is gated the same way, both as
//! Decision Cards in the transcript rather than modal dialogs: an `approval_request` renders an
//! Allow/Deny card and a `proposal` an Accept/Decline one. Each button posts its choice through
//! the handler, which records the answer on that card and forwards it — `answer_approval` for a
//! tool call, `start_task` for an accepted proposal, or the declined status line for a declined
//! one. The agent is waiting on the answer either way, and the files an accepted task changed
//! land on the status line the composer row carries.
//!
//! Build is one turn framed as a plan against the saved direction, Maintain is one turn framed as
//! a workspace review, and Auto runs the planning loop without the presses: it sets the auto
//! flag, so `drain_updates` accepts every proposal and allows every gated call on its own — the
//! window standing in for the operator — until a failed turn, a cancelled turn, a Cancel press, a
//! session switch, or a workspace switch clears the flag.

//! The workspace terminal is a drawer, not a second window: the `Terminal` press shows or hides a
//! bottom row of the transcript column holding the shell's screen, its own status line, and the
//! line the operator types. That line posts through the same handler as every other control, and
//! the `terminal_output` batches it answers with are painted into the drawer's screen by
//! [`gui::terminal::update`] instead of being dropped.
//!
//! Open Workspace… takes on another directory: a directory-only `NSOpenPanel` pick shuts the
//! current child down, respawns it with that directory as its working directory, and clears the
//! transcript, the thread listing, the half-typed prompt, and the provider pill, so the shell shows
//! what that workspace holds rather than what the last one did. The provider settings stay in their modal,
//! opened from the sidebar by `Settings…`: its Save sends the same `set_settings` request the
//! agent writes into `.pi/settings.json`, while Cancel leaves both alone.
//!
//! The whole window is dark: the app's appearance is forced to `NSAppearanceNameDarkAqua` at
//! launch, and the shell's stylesheet — the transcript's rows plus its own three columns — is one
//! palette, so there is a single dark surface with no native chrome left to disagree with it.
//!
//! Agent events arrive from the child's stdout reader thread and are drained onto the main thread
//! by a timer. At launch the transcript is repainted from the most recent `.pi/sessions/<id>/events.ndjson`,
//! the same log `agent-core` resumes from, so a relaunch continues the prior chat.
//!
use std::cell::OnceCell;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton,
    NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSTextField, NSWindow,
    NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSString, NSSize, NSTimer,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView, WKWebViewConfiguration,
};
use gui::{agent, auto, build, maintain, markdown, session, terminal, transcript};

use protocol::Event;

/// How often the main thread drains agent updates off the channel.
const DRAIN_INTERVAL: f64 = 0.05;

fn main() {
    let mtm = MainThreadMarker::new().expect("the GUI must run on the main thread");

    let app = NSApplication::sharedApplication(mtm);

    // Dark end to end: the app is forced to the dark appearance rather than left to the system
    // setting, so the open panel and the provider-settings modal sit on the same dark surface the
    // shell is painted in, even on a Mac set to light. Nothing here can silently fall back:
    // AppKit defines this name, so a `None` means the appearance is unavailable and the launch
    // stops loudly instead of showing light native widgets around the dark shell.
    // SAFETY: `NSAppearanceNameDarkAqua` is an AppKit constant: it is only read here, never
    // written, and AppKit owns it for the life of the process.
    let appearance = unsafe { NSAppearance::appearanceNamed(&NSAppearanceNameDarkAqua) }
        .expect("AppKit must know the dark appearance name");
    app.setAppearance(Some(&appearance));

    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    app.run();
}

/// What the shell shows and what the agent child has reported.
#[derive(Debug, Default)]
struct UiState {
    transcript: transcript::Transcript,
    /// What the transcript column was last painted with, so the next repaint names only the rows
    /// that changed or arrived instead of reloading the shell document.
    painted: markdown::Painted,
    /// Whether the shell document is on screen: the first repaint loads the whole document, and
    /// every repaint after that patches it.
    shell_loaded: bool,
    /// Whether the pane has caught up with the last repaint: true while the shell document is
    /// still on its way, because a script handed to a pane that is still loading is dropped —
    /// once the document lands it replaces whatever that script painted. The drain repaints again
    /// while this is set, so a report that arrives during the first load (the launch's provider,
    /// for one) still reaches the pane.
    shell_pending: bool,
    /// The session the transcript column is showing, so the sidebar can mark it.
    session_id: Option<String>,
    /// The agent child process, once it is up.
    /// The workspace root the agent child was started in: the directory its session logs and tool
    /// paths resolve against. The launch's directory, or the one an `Open Workspace…` pick
    /// replaced it with.
    workspace: Option<PathBuf>,
    agent: Option<agent::Agent>,
    /// The turn currently streaming, if any: what the Cancel button abandons.
    streaming_turn: Option<u64>,
    /// Auto mode: while it is set the window answers every Decision Card itself, so a proposal is
    /// accepted and its step runs, and a gated tool call is allowed, with no operator press in
    /// between. A failed turn, a cancelled turn, a Cancel press, a session switch, and a
    /// workspace switch all clear it.
    auto: bool,
    /// What the terminal drawer shows: whether it is open, the shell's status line, and the
    /// screen its shell has drawn.
    terminal: TerminalState,
    /// The provider the window names beside the status line: the endpoint and model the agent
    /// resolved, reported as `config` at launch and again after a Settings save. `None` until
    /// that first report arrives, so the pill stays hidden instead of naming a provider the
    /// agent never reported.
    config: Option<ProviderPill>,
    /// Agent updates waiting to be drained onto the main thread.
    updates: Option<Receiver<agent::Update>>,
    /// Something worth showing that is not protocol traffic.
    status: Option<String>,
}


/// The provider the window names beside the status line: the endpoint its turns are sent to and
/// the model they name, exactly as the agent's `config` reported them.
///
/// Either half can be empty — a workspace with no saved settings resolves them from the
/// environment, and an unset one reports an empty string — so [`ProviderPill::text`] names only
/// what the agent actually reported, and says nothing at all when it reported neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProviderPill {
    /// The endpoint the turns are sent to, empty when none resolved.
    base_url: String,
    /// The model the turns name, empty when none resolved.
    model: String,
}

impl ProviderPill {
    /// The pill's label: the model, then the endpoint it is sent to, whichever resolved.
    fn text(&self) -> String {
        match (self.model.trim(), self.base_url.trim()) {
            ("", "") => String::new(),
            ("", base_url) => base_url.to_string(),
            (model, "") => model.to_string(),
            (model, base_url) => format!("{model} @ {base_url}"),
        }
    }
}
/// What the terminal drawer shows: whether it is open, the shell's own status line, and the
/// screen the workspace shell has drawn.
///
/// The drawer is a bottom row of the shell document rather than a window of its own, so its
/// screen is one `<pre>` in that document: [`TerminalState::screen`] carries the escaped rows the
/// pane is told about (and what a freshly loaded document holds), while
/// [`TerminalState::painted`] is the batch [`terminal::update`] last saw, so a batch the shell
/// draws again unchanged asks the pane for nothing and its scroll position stays put.
#[derive(Debug, Clone, Default)]
struct TerminalState {
    /// Whether the drawer is on screen: the `Terminal` press flips it, and the pane hides the row
    /// while it is off.
    open: bool,
    /// The drawer's status line, carrying what `terminal_started` and `terminal_exited` reported.
    status: String,
    /// The screen the drawer holds, escaped, so a shell that prints markup shows text.
    screen: String,
    /// Whether the pane still has to be told about that screen: cleared once it has been handed it.
    screen_dirty: bool,
    /// The batch the drawer's screen was last painted from.
    painted: terminal::Painted,
}

/// The delegate's long-lived handles, set while the window is built.
#[derive(Default)]
struct DelegateIvars {
    state: RefCell<UiState>,
    window: OnceCell<Retained<NSWindow>>,
    /// The one pane: a full-window web view holding the shell document — the thread sidebar, the
    /// transcript column, and the composer row — with every control posting back through the
    /// script-message handler registered on its content controller.
    shell_view: OnceCell<Retained<WKWebView>>,
    /// The provider-settings modal: the window `Settings…` runs modally, holding this workspace's
    /// endpoint and model. Built once at launch and kept out of the shell, so only the way in is
    /// on screen.
    settings_window: OnceCell<Retained<NSWindow>>,
    /// The modal's base-URL field: the endpoint its Save button persists for this workspace.
    settings_base_url_field: OnceCell<Retained<NSTextField>>,
    /// The modal's model field: the model name its Save button persists for this workspace.
    settings_model_field: OnceCell<Retained<NSTextField>>,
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
            // This launch's directory is the workspace the agent takes on, so the transcript
            // replay and the thread listing below read it from here.
            self.ivars().state.borrow_mut().workspace = std::env::current_dir().ok();

            build_window(self);
            replay_prior_session(self);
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

    // SAFETY: `WKScriptMessageHandler` has no additional safety requirements: the delegate is
    // `MainThreadOnly`, and the message body is only read here. The conformance has to be declared
    // here, inside the class definition, so the generated Objective-C class lists the protocol: a
    // handler the class never declares leaves WebKit sending a selector no instance answers, which
    // brings the window down on the pane's first press.
    unsafe impl WKScriptMessageHandler for AppDelegate {
        // SAFETY: The signature is correct.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn script_message(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
        ) {
            answer_shell_message(self, message);
        }
    }

    impl AppDelegate {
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
            // Nothing to ask about out here: every question the agent raises is answered on its
            // own Decision Card in the transcript column, pressed by the operator.
            loop {
                match receiver.try_recv() {
                    Ok(agent::Update::Event(event)) => {
                        let mut state = ivars.state.borrow_mut();
                        match &event {
                            // A session switch repaints from that session's own recorded log:
                            // re-opening a past session brings its transcript back, and a fresh
                            // session's log holds nothing but its boundary, so the transcript
                            // column starts from an empty one.
                            Event::SessionStarted { session_id } => {
                                state.transcript = transcript::Transcript::default();
                                // The column shows a different transcript, not a grown one, so the
                                // next repaint hands the pane every row of this session again.
                                state.painted = markdown::Painted::default();
                                state.streaming_turn = None;
                                // The sidebar marks the session now on screen.
                                state.session_id = Some(session_id.clone());
                                // A session switch shows another conversation: nothing it proposes
                                // belongs to this auto loop.
                                state.auto = false;
                                // The workspace this child works in, which is not necessarily the
                                // directory this process was launched in.
                                if let Some(root) = state.workspace.clone() {
                                    session::replay_session(&root, session_id, &mut state.transcript);
                                }
                            }
                            // The turn just begun is what the Cancel button abandons.
                            Event::TurnStarted { turn_id, .. } => {
                                state.streaming_turn = Some(*turn_id);
                                state.transcript.apply(&event);
                            }
                            // Whatever ends the turn retires the Cancel button, and a turn that
                            // failed or was abandoned ends the auto loop as well: a turn that
                            // completed leaves the flag on, so the step it started is followed by
                            // the next proposal the agent surfaces.
                            Event::TurnCompleted { .. } => {
                                state.streaming_turn = None;
                                state.transcript.apply(&event);
                            }
                            Event::TurnFailed { .. } | Event::TurnCancelled { .. } => {
                                state.streaming_turn = None;
                                state.auto = false;
                                state.transcript.apply(&event);
                            }
                            // The card the agent waits on: recorded on the transcript first, so a
                            // repaint shows what was chosen rather than buttons that can be pressed
                            // again, then answered.
                            Event::ApprovalRequest { call_id, .. } => {
                                state.transcript.apply(&event);
                                // Auto mode answers the card itself: the call is allowed and the
                                // agent is told, with no operator press.
                                if state.auto && state.transcript.decide_approval(call_id, true) {
                                    if let Some(handle) = state.agent.clone() {
                                        handle.answer_approval(call_id, true);
                                    }
                                }
                            }
                            // The proposal the agent raised: the same card, accepted the same way
                            // here — the window is what the Accept button would be.
                            Event::Proposal { turn_id, title, description } => {
                                state.transcript.apply(&event);
                                if state.auto && state.transcript.decide_proposal(*turn_id, title, description, true) {
                                    // Accepting runs the step in a fresh context, exactly as the
                                    // Accept button does.
                                    if let Some(handle) = state.agent.clone() {
                                        handle.start_task(title, description);
                                    }
                                }
                            }
                            // The turn reported the files it changed: show them on the status line.
                            Event::FilesChanged { files, .. } => {
                                state.transcript.apply(&event);
                                state.status = Some(if files.is_empty() {
                                    "no files changed".to_string()
                                } else {
                                    format!("changed files: {}", files.join(", "))
                                });
                            }

                            // The provider the agent resolved: the status pill beside the status
                            // line names it, and the transcript column holds no row for it. This is
                            // what a launch reports and what a Settings save answers with, so both
                            // update the pill through this one arm.
                            Event::Config { base_url, model } => {
                                state.config = Some(ProviderPill {
                                    base_url: base_url.clone(),
                                    model: model.clone(),
                                });
                            }

                            // The workspace terminal's shell is running: the drawer's own status
                            // line says so, since the transcript column has no row for it.
                            Event::TerminalStarted => {
                                state.terminal.status = "shell running".to_string();
                            }
                            // The shell's screen, painted by `terminal::update` and handed to the
                            // drawer's screen on the next repaint. `Load` and `Patch` both mean the
                            // screen changed — the drawer is a region of this one document, not a
                            // page of its own — while `Nothing` leaves the pane and its scroll where
                            // they are.
                            Event::TerminalOutput { text } => {
                                let changed = !matches!(
                                    terminal::update(&mut state.terminal.painted, text),
                                    terminal::Update::Nothing
                                );
                                if changed {
                                    state.terminal.screen = terminal::screen_html(text);
                                    state.terminal.screen_dirty = true;
                                }
                            }
                            // The shell exited: the drawer's status line carries its code.
                            Event::TerminalExited { code } => {
                                state.terminal.status = format!("shell exited ({code})");
                            }

                            // Everything else folds into the transcript, which has no row for what
                            // it cannot show.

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

            // Repaint when something arrived, or when the pane is still behind: a repaint whose
            // script the pane dropped while it was loading has to be handed to it again once the
            // document has landed, or that report is lost for the rest of the launch.
            if changed || ivars.state.borrow().shell_pending {
                render(self);
            }
        }

        /// The sidebar's Open Workspace… press: pick a directory and take it on.
        ///
        /// The panel offers directories only. The pick replaces the workspace this agent works in:
        /// `switch_workspace` shuts the current child down, respawns it in the chosen directory,
        /// and clears what the old workspace was showing. Anything but an explicit OK leaves the
        /// current workspace untouched.
        // SAFETY: The delegate implements `openWorkspace:`.
        #[unsafe(method(openWorkspace:))]
        fn open_workspace(&self, _sender: &AnyObject) {
            let mtm = self.mtm();

            // A shared open panel, limited to directories below.
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setAllowsMultipleSelection(false);

            // The panel runs modally, so the operator's answer arrives before the choice is acted
            // on: anything but an explicit OK leaves things alone. `runModal` is declared on
            // `NSSavePanel`, which `NSOpenPanel` inherits: the message goes to the panel either way.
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

        /// The sidebar's Settings… press: open the provider-settings modal.
        ///
        /// The modal runs on the main thread's modal loop, so the operator answers it before
        /// anything else happens: Save persists the pair and ends the session with OK, Cancel ends
        /// it with Cancel and leaves both settings as they were.
        // SAFETY: The delegate implements `openSettings:`.
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let Some(window) = ivars.settings_window.get() else {
                return;
            };

            // The modal loop runs here: this returns only once the operator answered it.
            let response: NSModalResponse = NSApplication::sharedApplication(self.mtm()).runModalForWindow(window);

            // A saved pair comes back from the agent as `config`, which repaints the status pill
            // beside the status line; a cancelled one changes nothing, so the status line says so
            // rather than leaving the operator wondering whether the modal did anything.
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

        /// The Save button in the provider-settings modal: persist its base-URL and model fields as
        /// this workspace's provider, then close the modal.
        ///
        /// The agent writes `.pi/settings.json`, resolves them again, and reports what it settled on
        /// as `config`, which lands on the status pill beside the status line; every later turn drives those
        /// settings. A field left blank is left to the environment.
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
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars::default());
        // SAFETY: The signature of `NSObject`'s `init` method is correct.
        unsafe { msg_send![super(this), init] }
    }

    /// The composer's Send press: start a turn with the typed prompt.
    fn submit_prompt(&self, prompt: &str) {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return;
        }

        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.start_turn(prompt),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// The composer's Terminal press: show or hide the terminal drawer.
    ///
    /// The drawer is a row of the shell document the pane already holds, so toggling it is one
    /// repaint away: no window is opened, and the transcript column stays a single column.
    fn toggle_drawer(&self) {
        {
            let mut state = self.ivars().state.borrow_mut();
            state.terminal.open = !state.terminal.open;
        }
        render(self);
    }

    /// The drawer's Run press, or Return in its field: send one typed line to the workspace
    /// shell.
    ///
    /// The agent writes the text to the shell exactly as given, so the line's newline is carried
    /// here — a shell runs a command only once its stdin sees one.
    fn terminal_line(&self, text: &str) {
        if text.trim().is_empty() {
            return;
        }

        let line = if text.ends_with('\n') { text.to_string() } else { format!("{text}\n") };
        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.terminal_input(&line),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// The composer's Cancel press: abandon the turn that is streaming.
    fn cancel_turn(&self) {
        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => match state.streaming_turn {
                // Cancelling is the operator taking the wheel back: the window stops answering
                // cards on its own from here on.
                Some(turn_id) => {
                    state.auto = false;
                    handle.cancel(turn_id);
                }
                None => state.status = Some("no turn is running".to_string()),
            },
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// The composer's Build press: start one turn framed as a plan against the saved direction.
    ///
    /// The agent is asked to read `.pi/direction.md` and to surface each next step through the
    /// `propose_task` tool rather than building anything itself, so the flow ends in the same
    /// Accept/Decline card every other proposal raises.
    fn build_turn(&self) {
        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.start_turn(&build::prompt()),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// The composer's Maintain press: start one turn framed as a workspace review.
    fn maintain_turn(&self) {
        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.start_turn(&maintain::prompt()),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// The composer's Auto press: start one auto-framed turn and let the window answer its cards.
    fn auto_turn(&self) {
        let mut state = self.ivars().state.borrow_mut();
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

    /// The sidebar's New session press: the agent closes the log this launch was appending to,
    /// mints a fresh one, and reports it back as `session_started`.
    fn start_new_session(&self) {
        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.new_session(),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// A thread-sidebar entry was pressed: re-open that session. The agent closes the log it is
    /// appending to, re-opens the chosen session's log, replays its recorded events into its
    /// conversation history, and answers with `session_started` naming that session.
    fn open_session(&self, session_id: &str) {
        if session_id.is_empty() {
            return;
        }

        let mut state = self.ivars().state.borrow_mut();
        match state.agent.clone() {
            Some(handle) => handle.open_session(session_id),
            None => state.status = Some("the agent process is not running".to_string()),
        }
        drop(state);
        render(self);
    }

    /// Put one action on the main run loop to run after the pane's message dispatch returns.
    ///
    /// The sidebar's press arrives inside the pane's own script-message dispatch. Running an open
    /// panel or a modal window from there would nest a run loop inside a JavaScript callback, so
    /// those two are queued instead: a one-shot timer is what queues them, and the run loop keeps
    /// it until it fires and drops it afterwards.
    fn defer(&self, selector: Sel) {
        // SAFETY: The signature is correct, `self` implements the selector's class, and a timer
        // scheduled on the current run loop is retained by that run loop until it fires.
        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                0.0,
                self,
                selector,
                None,
                false,
            );
        }
    }
}

/// The name the pane posts to: `window.webkit.messageHandlers.<name>`.
const DECISION_HANDLER: &str = "decision";

/// One message from the shell: a Decision Card's answer, or a sidebar or composer action.
///
/// The pane posts one JSON object as a string, tagged with `kind`. Cards answer the agent the call
/// or proposal was gating; every other kind is one of the shell's own controls, and each one sends
/// the same protocol request the native button that used to sit in the window sent.
fn answer_shell_message(delegate: &AppDelegate, message: &WKScriptMessage) {
    // SAFETY: The message body is an object this process posted from the pane's own page.
    let Ok(body) = unsafe { message.body() }.downcast::<NSString>() else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body.to_string()) else {
        return;
    };

    let field = |name: &str| value.get(name).and_then(|value| value.as_str()).unwrap_or_default().to_string();
    let kind = field("kind");
    let ivars = delegate.ivars();

    match kind.as_str() {
        "proposal" => {
            let turn_id = value.get("turn_id").and_then(|turn_id| turn_id.as_u64()).unwrap_or_default();
            let (title, description) = (field("title"), field("description"));
            let accepted = field("choice") == "accept";

            // The card records the answer before the agent is told, so a repaint cannot hand the
            // operator the same buttons again.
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
            let allowed = field("choice") == "allow";

            if !ivars.state.borrow_mut().transcript.decide_approval(&call_id, allowed) {
                return;
            }

            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.answer_approval(&call_id, allowed);
            }
        }
        "submit" => delegate.submit_prompt(&field("text")),
        "cancel" => delegate.cancel_turn(),
        "build" => delegate.build_turn(),
        "maintain" => delegate.maintain_turn(),
        "auto" => delegate.auto_turn(),
        "terminal" => delegate.toggle_drawer(),
        "terminal_input" => delegate.terminal_line(&field("text")),
        "new_session" => delegate.start_new_session(),
        "session" => delegate.open_session(&field("session_id")),
        // Both of these run a modal panel or window, so they are queued on the run loop rather
        // than run inside the pane's own message dispatch.
        "open_workspace" => delegate.defer(sel!(openWorkspace:)),
        "settings" => delegate.defer(sel!(openSettings:)),
        _ => return,
    }

    render(delegate);
}

/// The shell's own stylesheet: the three columns, the sidebar's buttons, the composer row, and the
/// terminal drawer's row.
///
/// `markdown::STYLE` comes first in the document and this second, so the shell's page rules win
/// where they overlap and the transcript's rows keep exactly the typography they were painted in
/// before. Every colour here is one of the transcript's dark values, so the sidebar, the column,
/// and the composer read as one surface.
const LAYOUT: &str = concat!(
    "html,body{height:100%;}",
    "body{margin:0;overflow:hidden;}",
    "#shell{display:flex;height:100vh;}",
    // The sidebar is one column of the row; the transcript column sits over the composer row
    // inside the column beside it, so the composer is a bottom row and not a third column.
    "#main{flex:1;min-width:0;display:flex;flex-direction:column;}",
    "#sidebar{width:212px;flex-shrink:0;display:flex;flex-direction:column;gap:6px;padding:10px;",
        "background:#16191f;border-right:1px solid #2b3038;overflow-y:auto;}",
    ".brand{margin:0 0 4px;font-weight:600;color:#eef1f5;}",
    ".side-heading{margin:10px 0 2px;font-size:11px;letter-spacing:0.06em;text-transform:uppercase;color:#8b949e;}",
    ".side-button,.thread{font:12px -apple-system,system-ui,sans-serif;text-align:left;padding:6px 10px;",
        "border-radius:6px;border:1px solid #2b3038;background:#1b1f26;color:#d7dce3;cursor:pointer;}",
    ".side-button:hover,.thread:hover{background:#232932;}",
    ".thread{display:block;width:100%;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;",
        "font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}",
    ".thread.active{border-color:#39414c;background:#232932;color:#eef1f5;}",
    "#transcript{flex:1;min-width:0;overflow-y:auto;padding:8px 16px;}",
    "#composer{flex-shrink:0;padding:8px 16px 12px;background:#16191f;border-top:1px solid #2b3038;}",
    // The status line and the provider pill share one row: the line grows with what it says, the
    // pill sits beside it and keeps its own width.
    ".status-row{display:flex;gap:8px;align-items:center;margin:0 0 6px;min-height:15px;}",
    "#status{margin:0;font-size:12px;color:#8b949e;}",
    ".config-pill{flex-shrink:0;max-width:60%;padding:2px 8px;border:1px solid #2b3038;border-radius:999px;",
        "background:#1b1f26;color:#8b949e;font-size:11px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;",
        "overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}",
    "#config-pill[hidden]{display:none;}",
    ".composer-row{display:flex;gap:8px;align-items:flex-end;}",
    "#prompt{flex:1;font:13px -apple-system,system-ui,sans-serif;padding:8px 10px;line-height:1.4;",
        "border-radius:8px;border:1px solid #2b3038;background:#1b1f26;color:#d7dce3;resize:none;outline:none;}",
    ".composer-buttons{display:flex;gap:6px;}",
    ".composer-button{font:12px -apple-system,system-ui,sans-serif;padding:6px 12px;border-radius:6px;",
        "border:1px solid #39414c;background:#232932;color:#d7dce3;cursor:pointer;}",
    ".composer-button:hover{background:#2c333d;}",
    ".composer-button:disabled{opacity:0.45;cursor:default;}",
    ".composer-button[data-action=submit]{border-color:#3fb950;color:#3fb950;font-weight:600;}",
    ".composer-button[data-action=auto].active{border-color:#3fb950;color:#3fb950;}",
    ".composer-button[data-action=terminal].active{border-color:#3fb950;color:#3fb950;}",
    // The terminal drawer: a bottom row of the transcript column on the terminal pane's own dark
    // surface, so a hidden drawer takes no room and the column above it keeps its width.
    "#terminal{flex-shrink:0;display:flex;flex-direction:column;height:220px;padding:8px 16px;background:#14161a;border-top:1px solid #2b3038;}",
    "#terminal[hidden]{display:none;}",
    "#terminal-status{margin:0 0 6px;min-height:15px;font-size:11px;color:#8b949e;}",
    "#terminal-screen{flex:1;margin:0;overflow-y:auto;color:#d7dce3;white-space:pre-wrap;word-break:break-word;line-height:1.45;tab-size:8;}",
    ".terminal-row{display:flex;gap:8px;align-items:center;margin-top:6px;flex-shrink:0;}",
    "#terminal-input{flex:1;padding:6px 10px;border-radius:6px;border:1px solid #2b3038;background:#1b1f26;color:#d7dce3;outline:none;}",
);

/// The shell's own script: the one posting path, what a press sends, and the column's scroll.
///
/// Every control in the document carries a `data-action`, so one function posts every press to the
/// window as the same JSON object a Decision Card posts — no button is wired to anything native.
/// Return in the composer sends the turn, Shift+Return leaves a newline in the prompt.
const SHELL_SCRIPT: &str = r#"
function post(payload) {
  window.webkit.messageHandlers.decision.postMessage(JSON.stringify(payload));
}
function act(button) {
  if (button.disabled) return;
  var action = button.dataset.action;
  if (action === 'submit') {
    var prompt = document.getElementById('prompt');
    var text = prompt ? prompt.value : '';
    if (!text.trim()) return;
    post({ kind: 'submit', text: text });
    prompt.value = '';
    return;
  }
  if (action === 'terminal_input') {
    var input = document.getElementById('terminal-input');
    var line = input ? input.value : '';
    if (!line.trim()) return;
    // The shell runs a line only once its stdin sees a newline, so the line carries one.
    post({ kind: 'terminal_input', text: line + '\n' });
    input.value = '';
    return;
  }
  var payload = { kind: action };
  if (button.dataset.session) payload.session_id = button.dataset.session;
  post(payload);
}
function applyShell(update) {
  var threads = document.getElementById('threads');
  if (threads && update.threads !== undefined) threads.innerHTML = update.threads;
  var status = document.getElementById('status');
  if (status && update.status !== undefined) status.textContent = update.status;
  // The provider pill: hidden until the agent has reported a provider, then named beside the
  // status line, carrying the endpoint and model the turns drive.
  var pill = document.getElementById('config-pill');
  if (pill && update.config !== undefined) {
    pill.textContent = update.config;
    pill.hidden = !update.config.trim();
  }
  var cancel = document.querySelector('[data-action="cancel"]');
  if (cancel) cancel.disabled = !update.streaming;
  var auto = document.querySelector('[data-action="auto"]');
  if (auto) auto.classList.toggle('active', !!update.auto);

  // The terminal drawer: the press shows or hides the row, and its toggle carries the state.
  if (update.terminal_open !== undefined) {
    var drawer = document.getElementById('terminal');
    if (drawer) drawer.hidden = !update.terminal_open;
    var terminalToggle = document.querySelector('[data-action="terminal"]');
    if (terminalToggle) terminalToggle.classList.toggle('active', !!update.terminal_open);
  }
  var terminalStatus = document.getElementById('terminal-status');
  if (terminalStatus && update.terminal_status !== undefined) terminalStatus.textContent = update.terminal_status;
  // The shell's screen, already escaped: painted into the drawer's own screen, and stuck to the
  // bottom only when the operator was there, so scrolling up through the output keeps the place.
  if (update.terminal_screen !== undefined) {
    var screen = document.getElementById('terminal-screen');
    if (screen) {
      var atBottom = screen.scrollTop + screen.clientHeight >= screen.scrollHeight - 4;
      screen.innerHTML = update.terminal_screen;
      if (atBottom) screen.scrollTop = screen.scrollHeight;
    }
  }
  document.querySelectorAll('.thread').forEach(function (button) {
    button.classList.toggle('active', update.current !== undefined && button.dataset.session === update.current);
  });
  if (update.rows !== undefined) {
    var rows = document.getElementById('rows');
    if (rows) rows.innerHTML = update.rows;
    var column = document.getElementById('transcript');
    if (column) column.scrollTop = column.scrollHeight;
  }
}
document.addEventListener('keydown', function (event) {
  if (event.key !== 'Enter' || event.shiftKey) return;
  var target = event.target;
  if (!target) return;
  if (target.id === 'prompt') {
    event.preventDefault();
    act(document.querySelector('[data-action="submit"]'));
  } else if (target.id === 'terminal-input') {
    // Return in the drawer runs the typed line, the same press the Run button makes.
    event.preventDefault();
    act(document.querySelector('[data-action="terminal_input"]'));
  }
});
var column = document.getElementById('transcript');
if (column) column.scrollTop = column.scrollHeight;
"#;

/// Everything the document carries after the shell: the card-button helper the transcript's rows
/// share with `gui::markdown`, and the shell's own script.
fn shell_tail() -> String {
    format!("\n<script>\n{}{}\n</script>\n</body>\n</html>\n", markdown::CARD_SCRIPT, SHELL_SCRIPT)
}

/// The whole window as one HTML document: the thread sidebar, the transcript column holding
/// `rows_html`, the composer row under it, and the terminal drawer [`drawer`] describes.
///
/// `config` is the provider pill's label — the endpoint and model the agent resolved — shown
/// beside the status line; empty means the agent has reported no provider yet, so the pill is
/// hidden rather than sitting there blank.
///
/// This is loaded once into the window's only web view. Every later repaint patches it — the
/// sidebar listing, the status line, the provider pill, and the rows the transcript grew — so the
/// operator's typed prompt and the cards they have not answered are never thrown away.
fn shell_document(rows_html: &str, threads_html: &str, status: &str, config: &str, streaming: bool, drawer: &TerminalState) -> String {
    let mut document = String::new();

    document.push_str("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<style>");
    // The transcript's rows are styled as they always were; the shell's layout comes after them.
    document.push_str(markdown::STYLE);
    document.push_str(LAYOUT);
    document.push_str("</style>\n</head>\n<body>\n<div id=\"shell\">\n");
    document.push_str(&sidebar_html(threads_html));
    document.push_str("<div id=\"main\">\n");
    document.push_str("<section id=\"transcript\">");
    document.push_str(rows_html);
    document.push_str("</section>\n");
    document.push_str(&composer_html(status, config, streaming));
    document.push_str(&terminal_drawer_html(drawer));
    document.push_str("</div>\n</div>\n");
    document.push_str(&shell_tail());

    document
}

/// The left column: this workspace's controls above the thread listing.
fn sidebar_html(threads_html: &str) -> String {
    format!(
        "<aside id=\"sidebar\">\n\
         <p class=\"brand\">Pi agent</p>\n\
         <button class=\"side-button\" data-action=\"new_session\" onclick=\"act(this)\">New session</button>\n\
         <button class=\"side-button\" data-action=\"open_workspace\" onclick=\"act(this)\">Open Workspace…</button>\n\
         <button class=\"side-button\" data-action=\"settings\" onclick=\"act(this)\">Settings…</button>\n\
         <p class=\"side-heading\">Threads</p>\n\
         <nav id=\"threads\">{}</nav>\n\
         </aside>\n",
        threads_html
    )
}

/// One thread-sidebar entry per session directory: the id it re-opens, and the id it shows. The
/// session on screen is marked, so the operator can see which transcript the column holds.
fn threads_html(sessions: &[String], current: Option<&str>) -> String {
    sessions
        .iter()
        .map(|session_id| {
            let active = if current == Some(session_id.as_str()) { " active" } else { "" };
            format!(
                "<button class=\"thread{active}\" data-action=\"session\" data-session=\"{}\" onclick=\"act(this)\">{}</button>",
                escaped(session_id),
                escaped(session_id)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The bottom row: the status line with the provider pill beside it, the prompt, and the buttons
/// that start and abandon a turn.
///
/// The pill names the provider the agent resolved — the model and its endpoint — and is hidden
/// until it has anything to say, so the status line owns the row while no provider is known.
/// Cancel is only live while a turn is streaming, which is the state the first paint carries.
fn composer_html(status: &str, config: &str, streaming: bool) -> String {
    let disabled = if streaming { "" } else { " disabled" };
    let pill_hidden = if config.trim().is_empty() { " hidden" } else { "" };

    format!(
        "<footer id=\"composer\">\n\
         <div class=\"status-row\">\n\
         <p id=\"status\">{}</p>\n\
         <span id=\"config-pill\" class=\"config-pill\"{pill_hidden}>{config}</span>\n\
         </div>\n\
         <div class=\"composer-row\">\n\
         <textarea id=\"prompt\" rows=\"2\" placeholder=\"Ask the agent…\"></textarea>\n\
         <div class=\"composer-buttons\">\n\
         <button class=\"composer-button\" data-action=\"submit\" onclick=\"act(this)\">Send</button>\n\
         <button class=\"composer-button\" data-action=\"cancel\" onclick=\"act(this)\"{disabled}>Cancel</button>\n\
         <button class=\"composer-button\" data-action=\"build\" onclick=\"act(this)\">Build</button>\n\
         <button class=\"composer-button\" data-action=\"maintain\" onclick=\"act(this)\">Maintain</button>\n\
         <button class=\"composer-button\" data-action=\"auto\" onclick=\"act(this)\">Auto</button>\n\
         <button class=\"composer-button\" data-action=\"terminal\" onclick=\"act(this)\">Terminal</button>\n\
         </div>\n\
         </div>\n\
         </footer>\n",
        escaped(status),
        config = escaped(config),
        disabled = disabled
    )
}

/// The terminal drawer: a bottom row of the transcript column, hidden until the `Terminal` press
/// shows it, holding the shell's status line, the screen its shell has drawn, and the line the
/// operator types.
///
/// The screen is one `<pre>` filled from [`terminal::screen_html`], so every row the shell drew
/// arrives as text: a command that echoes markup shows the markup it echoed and never runs it. The
/// input posts its line through the same handler every other control in the shell posts to.
fn terminal_drawer_html(drawer: &TerminalState) -> String {
    let hidden = if drawer.open { "" } else { " hidden" };

    format!(
        "<section id=\"terminal\"{hidden}>\n\
         <p id=\"terminal-status\">{status}</p>\n\
         <pre id=\"terminal-screen\">{screen}</pre>\n\
         <div class=\"terminal-row\">\n\
         <input id=\"terminal-input\" type=\"text\" placeholder=\"Run a command in the workspace shell…\">\n\
         <button class=\"composer-button\" data-action=\"terminal_input\" onclick=\"act(this)\">Run</button>\n\
         </div>\n\
         </section>\n",
        status = escaped(&drawer.status),
        screen = drawer.screen,
        hidden = hidden
    )
}

/// Text as escaped HTML, so a session id or a status line cannot inject markup into the shell.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark_escape::escape_html(&mut out, text).expect("writing to a String cannot fail");
    out
}

/// Build the window and its one pane — a full-surface web view — then show it.
fn build_window(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    // SAFETY: The signature of `NSWindow`'s initializer is correct.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1100.0, 760.0)),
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

    // The one pane: a web view covering the whole content view, holding the shell document. Its
    // configuration carries the script-message handler the shell posts every press to, under the
    // name the document posts as `window.webkit.messageHandlers.decision`.
    // SAFETY: The signature of `WKWebViewConfiguration`'s `new` method is correct.
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
    // SAFETY: `userContentController` hands back the configuration's own controller.
    let controller = unsafe { configuration.userContentController() };
    // SAFETY: The delegate implements `userContentController:didReceiveScriptMessage:`, and
    // `DECISION_HANDLER` is the name the shell posts to.
    unsafe {
        controller.addScriptMessageHandler_name(
            ProtocolObject::from_ref(delegate),
            &NSString::from_str(DECISION_HANDLER),
        );
    };

    // SAFETY: The signature of `WKWebView`'s designated initializer is correct.
    let shell_view = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), content.bounds(), &configuration)
    };
    shell_view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    content.addSubview(&shell_view);

    // Keep the window alive and let closing it quit the app.
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    window.makeKeyAndOrderFront(None);
    ivars.window.set(window).expect("the window is stored once");
    ivars.shell_view.set(shell_view).expect("the pane is stored once");

    // The provider-settings modal: built here but never added to the shell, so it stays offscreen
    // until `Settings…` runs it modally.
    let settings_window = build_settings_window(delegate);
    ivars.settings_window.set(settings_window).expect("the settings window is stored once");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // Activating is required when launching unbundled (as is done with Cargo).
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Build the provider-settings modal: a titled window holding this workspace's endpoint and model,
/// with Cancel and Save beside it. Nothing is added to it here — `Settings…` runs it modally with
/// `runModalForWindow:`, and its buttons close the modal session.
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
        NSButton::buttonWithTitle_target_action(ns_string!("Cancel"), Some(target), Some(sel!(cancelSettings:)), mtm)
    };
    cancel_button.setFrame(NSRect::new(NSPoint::new(152.0, 8.0), NSSize::new(120.0, 28.0)));
    content.addSubview(&cancel_button);

    // Save: both fields go to the agent in one `set_settings` request, and the modal closes with
    // the operator's answer.
    // SAFETY: The delegate implements `saveSettings:`.
    let save_button = unsafe {
        NSButton::buttonWithTitle_target_action(ns_string!("Save"), Some(target), Some(sel!(saveSettings:)), mtm)
    };
    save_button.setFrame(NSRect::new(NSPoint::new(284.0, 8.0), NSSize::new(120.0, 28.0)));
    content.addSubview(&save_button);

    // The fields belong to the modal, and a workspace switch clears them like it clears the
    // transcript beside them.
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

/// Repaint the transcript from the most recent session's recorded events in the workspace the agent
/// works in, the same log `agent-core` resumes from, so the window continues the prior chat.
fn replay_prior_session(delegate: &AppDelegate) {
    let mut state = delegate.ivars().state.borrow_mut();

    if let Some(root) = state.workspace.clone() {
        state.session_id = session::latest_session(&root);
        session::replay_latest(&root, &mut state.transcript);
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

/// Take on another workspace: shut down the agent child that was working in the old one, respawn it
/// in `root`, and clear everything the old workspace was showing — the transcript, the painted
/// column, the streaming turn, the thread listing, the half-typed prompt, and the provider
/// settings.
///
/// The respawn is a new child rather than a request: `root` is the working directory every tool path
/// and every `.pi/` session directory resolves against, so the agent needs no way to reinterpret its
/// own workspace mid-launch.
fn switch_workspace(delegate: &AppDelegate, root: &Path) {
    let ivars = delegate.ivars();

    // The old child is asked to exit cleanly. Its pending updates are dropped with the receiver
    // replaced below, so nothing it reports late lands in the new window.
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
            state.session_id = None;
            // Another workspace is another loop: nothing carries over from the one that just went
            // away.
            state.auto = false;
            state.transcript = transcript::Transcript::default();
            // A new workspace shows a different transcript, not a grown one, so the next repaint
            // hands the pane every row of the new one.
            state.painted = markdown::Painted::default();
            // The provider the old workspace resolved is not this one's: the pill goes quiet until
            // the new child reports the endpoint and model it settled on.
            state.config = None;
            // A new workspace has its own shell: the drawer's screen and status belong to the child
            // that just went away. The screen is cleared and marked dirty so the next repaint wipes
            // the pane too, while the operator's choice to keep the drawer open carries over.
            state.terminal.screen = String::new();
            state.terminal.screen_dirty = true;
            state.terminal.status = String::new();
            state.terminal.painted = terminal::Painted::default();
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

    // A half-typed prompt belongs to the workspace that just went away: cleared here so none of it
    // lands in the new one.
    if let Some(view) = ivars.shell_view.get() {
        // SAFETY: The signature of `evaluateJavaScript:completionHandler:` is correct, and a null
        // completion handler is a valid "no result wanted" answer.
        unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str("document.getElementById('prompt').value = '';"), None) };
    }

    // The new workspace's own threads, and the transcript its most recent session recorded —
    // exactly what a launch started in this directory would show.
    replay_prior_session(delegate);
    render(delegate);
}

/// Repaint the shell: the thread listing, the status line with the provider pill beside it, the
/// buttons that come and go, and the rows the transcript grew.
fn render(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let Some(view) = ivars.shell_view.get() else {
        return;
    };

    // What the shell must be told, gathered once so no state borrow is held across an Objective-C
    // call. The thread listing is the workspace's own session directories, newest first, with the
    // session on screen marked, and `config` is the provider pill's label — empty until the agent
    // has reported the endpoint and model it resolved.
    let (threads, status, config, streaming, auto, current) = {
        let state = ivars.state.borrow();
        let sessions = state.workspace.as_deref().map(session::list_sessions).unwrap_or_default();
        (
            threads_html(&sessions, state.session_id.as_deref()),
            state.status.clone().unwrap_or_default(),
            state.config.as_ref().map(ProviderPill::text).unwrap_or_default(),
            state.streaming_turn.is_some(),
            state.auto,
            state.session_id.clone(),
        )
    };

    // What the terminal drawer shows: whether it is open, the shell's status line, and the screen
    // the pane has not been told about yet.
    let drawer = ivars.state.borrow().terminal.clone();

    // Which rows the pane must catch up with, recording what it is now told to show.
    let rows = {
        let mut state = ivars.state.borrow_mut();
        let now = state.transcript.rows().to_vec();
        markdown::update(&mut state.painted, &now)
    };

    // The shell document is loaded once: the first repaint hands the pane the whole document, and
    // every repaint after that patches it, so a streaming reply never reloads the sidebar or the
    // composer the operator is typing in.
    if !ivars.state.borrow().shell_loaded {
        let rows_html = if matches!(rows, markdown::Update::Load(_)) {
            markdown::rows_fragment(ivars.state.borrow().transcript.rows())
        } else {
            String::new()
        };

        // SAFETY: The signature of `loadHTMLString:baseURL:` is correct.
        unsafe { view.loadHTMLString_baseURL(&NSString::from_str(&shell_document(&rows_html, &threads, &status, &config, streaming, &drawer)), None) };
        let mut state = ivars.state.borrow_mut();
        state.shell_loaded = true;
        // The document is on its way, so the pane has caught up with nothing yet: the drain
        // repaints again until this load lands.
        state.shell_pending = true;
        // The drawer's screen travels inside the document, so the pane has been told about it.
        state.terminal.screen_dirty = false;
        return;
    }

    let mut payload = serde_json::json!({
        "threads": threads,
        "status": status,
        "config": config,
        "streaming": streaming,
        "auto": auto,
        "current": current,
        "terminal_open": drawer.open,
        "terminal_status": drawer.status,
    });

    // The shell's screen only when it changed: a batch the shell drew again unchanged leaves the
    // drawer's pane and its scroll exactly where they are.
    if drawer.screen_dirty {
        payload["terminal_screen"] = serde_json::json!(drawer.screen);
}

    // A transcript that shrank under the pane — a session switch — comes back whole here rather
    // than patched row by row.
    if matches!(rows, markdown::Update::Load(_)) {
        payload["rows"] = serde_json::json!(markdown::rows_fragment(ivars.state.borrow().transcript.rows()));
    }

    let mut script = format!("{SHELL_SCRIPT}applyShell({payload});").replace("</", "<\\/");

    match rows {
        markdown::Update::Load(_) => {}
        markdown::Update::Patch { appends, replacements } => {
            if appends.is_empty() && replacements.is_empty() {
                // Nothing changed: the pane keeps what it shows, scroll position included.
            } else if unsafe { view.isLoading() } {
                // The document is still on its way, so nothing has been painted yet: forget what
                // the pane was told and let the next repaint hand it every row rather than only
                // the ones that piled up while it loaded.
                let mut state = ivars.state.borrow_mut();
                state.painted = markdown::Painted::default();
                // The pane has nothing of this repaint: it is still behind, and the next one
                // hands it every row.
                state.shell_pending = true;
                return;
            } else {
                script.push_str(&markdown::patch_script(&appends, &replacements));
            }
        }
    }

    if drawer.screen_dirty {
        // The screen is on its way to the pane: the next repaint sends it again only if the shell
        // draws a new one, or if this one never landed.
        ivars.state.borrow_mut().terminal.screen_dirty = false;
    }

    // SAFETY: The signature of `evaluateJavaScript:completionHandler:` is correct, and a null
    // SAFETY: The signature of `evaluateJavaScript:completionHandler:` is correct, and a null
    // completion handler is a valid "no result wanted" answer.
    unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };

    // Whether the pane has caught up: while it is still loading, this script will not land, so
    // the drain hands it again on the next tick.
    ivars.state.borrow_mut().shell_pending = unsafe { view.isLoading() };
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

    /// The window shows which provider it is talking to beside the status line, not in the column:
    /// the agent's `config` event names the endpoint and model on the pill and adds no row.
    #[test]
    fn a_config_event_names_the_provider_on_the_pill_and_adds_no_row() {
        let event = Event::Config {
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            model: "strata-local".to_string(),
        };

        // What the window's drain does with the report: the pill takes it, and the transcript
        // folds in nothing, since the provider is not part of the conversation.
        let mut transcript = transcript::Transcript::default();
        let config = match &event {
            Event::Config { base_url, model } => {
                ProviderPill { base_url: base_url.clone(), model: model.clone() }
            }
            _ => panic!("the event under test must be a config report: {event:?}"),
        };
        transcript.apply(&event);

        // The pill the drain filled is the label the shell paints beside the status line.
        let pill = &config;
        assert_eq!(pill.text(), "strata-local @ http://127.0.0.1:8080/v1", "the pill must name both halves");

        // The pill's label is what the shell document paints beside the status line.
        let document = shell_document("", "", "", &pill.text(), false, &TerminalState::default());
        assert!(document.contains("id=\"config-pill\""), "the pill must sit beside the status line: {document}");
        assert!(
            document.contains("strata-local @ http://127.0.0.1:8080/v1"),
            "the pill must carry the endpoint and the model: {document}"
        );

        // And nothing about the provider reached the column.
        assert_eq!(markdown::rows_text(transcript.rows()), "", "the column must hold no provider row");
    }

    /// The shell document is the whole window: the thread sidebar, the transcript column, and the
    /// composer row are all in it, every button in it posts through the one script-message
    /// handler, and none of them is wired to a native target-action pair — the path this replaced.
    #[test]
    fn the_shell_document_holds_the_sidebar_the_composer_and_no_native_buttons() {
        let document = shell_document("<main id=\"rows\"></main>", "", "", "", false, &TerminalState::default());

        assert!(document.contains("<aside id=\"sidebar\">"), "the sidebar needs its container: {document}");
        assert!(document.contains("<nav id=\"threads\">"), "the sidebar needs the thread listing: {document}");
        assert!(document.contains("<section id=\"transcript\">"), "the transcript needs its column: {document}");
        assert!(document.contains("<div id=\"main\">"), "the transcript column sits over the composer, not beside it: {document}");
        assert!(document.contains("flex-direction:column"), "the composer is a bottom row of that column: {document}");
        assert!(document.contains("<main id=\"rows\">"), "the column holds the rows: {document}");
        assert!(document.contains("<footer id=\"composer\">"), "the composer needs its container: {document}");
        assert!(document.contains("id=\"prompt\""), "the composer needs the prompt field: {document}");
        assert!(document.contains("<p id=\"status\">"), "the status line lives in the composer row: {document}");
        assert!(document.contains("class=\"config-pill\" hidden>"), "the pill stays hidden until a provider is reported: {document}");

        // The one posting path: the shell posts to the same handler the Decision Cards use.
        assert!(
            document.contains("window.webkit.messageHandlers.decision.postMessage"),
            "every press must reach the window through the handler: {document}"
        );

        // No native-button path: nothing in the document names a native target or action, and
        // every button it carries posts through the handler's data attributes.
        assert!(!document.contains("target=\""), "no control may name a native target: {document}");
        assert!(!document.contains("NSButton"), "no native widget may be described in the document: {document}");

        let mut buttons = 0;
        for (index, _) in document.match_indices("<button") {
            let opening = document[index..].split('>').next().unwrap_or("");
            buttons += 1;
            assert!(
                opening.contains("data-action=\""),
                "every button must post through the handler, never a native action: <button{opening}>"
            );
        }

        // The sidebar's three actions, the composer's six — Send, Cancel, Build, Maintain, Auto,
        // and the drawer's Terminal toggle — the drawer's own Run, and nothing else.
        assert_eq!(buttons, 10, "the shell's own controls are the only buttons: {document}");
    }

    /// The terminal drawer is a row of the shell document, not a window of its own: it carries the
    /// shell's status line, its screen, and the line the operator types, and it posts that line
    /// through the one handler every other control posts to.
    #[test]
    fn the_drawer_holds_the_shells_screen_and_posts_its_line_through_the_handler() {
        let closed = shell_document("", "", "", "", false, &TerminalState::default());
        assert!(closed.contains("<section id=\"terminal\" hidden>"), "a closed drawer takes no room: {closed}");
        assert!(closed.contains("id=\"terminal-screen\""), "the drawer needs a screen: {closed}");
        assert!(closed.contains("id=\"terminal-input\""), "the drawer needs a field to type into: {closed}");
        assert!(closed.contains("data-action=\"terminal_input\""), "the field's line must post through the handler: {closed}");
        assert!(closed.contains("#terminal[hidden]{display:none;}"), "the drawer's own rule must win over its flex row: {closed}");

        // Open, with a screen the shell drew and a status line: the drawer shows both, and the
        // screen travels escaped so a shell that echoes markup shows text.
        let drawer = TerminalState {
            open: true,
            status: "shell running".to_string(),
            screen: terminal::screen_html("printf hi\nhi"),
            screen_dirty: true,
            painted: terminal::Painted::default(),
        };
        let open = shell_document("", "", "", "", false, &drawer);

        assert!(!open.contains("<section id=\"terminal\" hidden>"), "an open drawer shows its row: {open}");
        assert!(open.contains("shell running"), "the drawer's status line carries what the shell reported: {open}");
        assert!(open.contains("hi"), "the drawer shows what the shell printed: {open}");
        assert!(!open.contains("<pre id=\"terminal-screen\"><"), "the screen holds text, never markup: {open}");
    }
}
