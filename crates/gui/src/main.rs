//! The windowed GUI: a minimal AppKit window fed by the `agent-core` child process.
//!
//! A thread sidebar on the left lists every session under `.pi/sessions/`; clicking one
//! sends `open_session`, and the agent re-opens that session's log, replays it into the
//! conversation, and answers `session_started`, which repaints the transcript from that
//! session's own recorded events. The window itself is a transcript — streamed assistant
//! text and tool rows — over a prompt field with Send, Cancel, Build, Maintain, and New session buttons, plus a status line
//! for anything the agent reports outside the protocol. A destructive tool call is
//! gated per call: an `approval_request` raises a modal Allow/Deny dialog and the
//! choice goes back to the agent, which is waiting on it.
//! A task proposal raises a modal Accept/Decline dialog the same way; Accept runs the
//! task in a fresh context, and the files the turn changed land on the status line.
//! Maintain is the one button that needs no typing: it sends a turn asking the agent to
//! review the workspace and surface each fix through that same proposal tool.
//!
//! Agent events arrive from the child's stdout reader thread and are drained onto the
//! main thread by a timer. At launch the transcript is
//! repainted from the most recent `.pi/sessions/<id>/events.ndjson`, the same
//! log `agent-core` resumes from, so a relaunch continues the prior chat.

use std::cell::OnceCell;
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSScrollView, NSTextField, NSTextView, NSWindow,
    NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSString, NSSize, NSTimer,
};

use gui::{agent, build, maintain, session, transcript};
use protocol::Event;

/// How often the main thread drains agent updates off the channel.
const DRAIN_INTERVAL: f64 = 0.05;

fn main() {
    let mtm = MainThreadMarker::new().expect("the GUI must run on the main thread");

    let app = NSApplication::sharedApplication(mtm);
    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    app.run();
}

/// What the window shows and what the agent child has reported.
#[derive(Debug, Default)]
struct UiState {
    transcript: transcript::Transcript,
    /// The agent child process, once it is up.
    agent: Option<agent::Agent>,
    /// The turn currently streaming, if any: what the Cancel button abandons.
    streaming_turn: Option<u64>,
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
    transcript_view: OnceCell<Retained<NSTextView>>,
    status_label: OnceCell<Retained<NSTextField>>,
    prompt_field: OnceCell<Retained<NSTextField>>,
    /// The direction field: the text the Save button persists as the workspace direction.
    direction_field: OnceCell<Retained<NSTextField>>,
    /// The base-URL field: the endpoint the Save settings button persists for this workspace.
    base_url_field: OnceCell<Retained<NSTextField>>,
    /// The model field: the model name the Save settings button persists for this workspace.
    model_field: OnceCell<Retained<NSTextField>>,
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
                    Some(turn_id) => handle.cancel(turn_id),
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
        // flow ends in the same Accept/Decline dialog every other proposal raises: Accept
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
        // the same Accept/Decline dialog every other proposal raises: Accept runs the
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

        /// The Save settings button fired: persist the base-URL and model fields as this
        /// workspace's provider. The agent writes `.pi/settings.json`, resolves them again, and
        /// reports what it settled on as `config`, which lands on the transcript's provider row;
        /// every later turn drives those settings. A field left blank is left to the environment.
        // SAFETY: The signature is correct.
        #[unsafe(method(saveSettings:))]
        fn save_settings(&self, _sender: &AnyObject) {
            let ivars = self.ivars();
            let (Some(base_url_field), Some(model_field)) = (ivars.base_url_field.get(), ivars.model_field.get()) else {
                return;
            };

            let base_url = base_url_field.stringValue().to_string().trim().to_string();
            let model = model_field.stringValue().to_string().trim().to_string();
            if base_url.is_empty() && model.is_empty() {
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
            // Tool calls waiting for this window's answer: asked once the queue is empty.
            let mut approvals: Vec<(String, String, String)> = Vec::new();
            // Task proposals awaiting this window's accept/reject choice.
            let mut proposals: Vec<(String, String)> = Vec::new();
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
                                state.streaming_turn = None;
                                if let Ok(root) = std::env::current_dir() {
                                    session::replay_session(&root, session_id, &mut state.transcript);
                                }
                                session_changed = true;
                            }
                            // The turn just begun is what the Cancel button abandons.
                            Event::TurnStarted { turn_id, .. } => {
                                state.streaming_turn = Some(*turn_id);
                                state.transcript.apply(&event);
                            }
                            // Whatever ends the turn retires the Cancel button.
                            Event::TurnCompleted { .. }
                            | Event::TurnFailed { .. }
                            | Event::TurnCancelled { .. } => {
                                state.streaming_turn = None;
                                state.transcript.apply(&event);
                            }
                            // A destructive tool is waiting for this window's answer.
                            Event::ApprovalRequest { call_id, name, input, .. } => {
                                state.transcript.apply(&event);
                                approvals.push((call_id.clone(), name.clone(), input.clone()));
                            }

                            // The model proposed a task: ask Accept/Decline once the queue drains.
                            Event::Proposal { title, description, .. } => {
                                state.transcript.apply(&event);
                                proposals.push((title.clone(), description.clone()));
                            }
                            // The turn reported the files it changed: show them as status.
                            Event::FilesChanged { files, .. } => {
                                state.transcript.apply(&event);
                                state.status = Some(if files.is_empty() {
                                    "no files changed".to_string()
                                } else {
                                    format!("changed files: {}", files.join(", "))
                                });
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

            // Answer the tool calls the agent is blocked on, one dialog each.
            for (call_id, name, input) in approvals {
                let approved = ask_approval(self.mtm(), &name, &input);

                let handle = ivars.state.borrow().agent.clone();
                if let Some(handle) = handle {
                    handle.answer_approval(&call_id, approved);
                }
            }

            // Ask about the task proposals the agent reported, one dialog each.
            for (title, description) in proposals {
                let accepted = ask_proposal(self.mtm(), &title, &description);

                match ivars.state.borrow().agent.clone() {
                    // Accept starts a fresh-context turn running the task.
                    Some(handle) if accepted => handle.start_task(&title, &description),
                    // Decline changes nothing: the agent is not waiting on it.
                    Some(_) => ivars.state.borrow_mut().status = Some(format!("declined proposal: {title}")),
                    None => {}
                }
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

/// Build the window and its widgets, then show it.
fn build_window(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    // SAFETY: The signature of `NSWindow`'s initializer is correct.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(760.0, 560.0)),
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

    // The transcript: a non-editable text view that scrolls and wraps.
    let transcript_view = NSTextView::new(mtm);
    transcript_view.setEditable(false);
    transcript_view.setVerticallyResizable(true);
    transcript_view.setHorizontallyResizable(false);
    transcript_view.setMinSize(NSSize::new(0.0, 0.0));
    transcript_view.setMaxSize(NSSize::new(1.0e9, 1.0e9));
    transcript_view.setTextContainerInset(NSSize::new(8.0, 8.0));
    // Wrap long rows at the view's width.
    if let Some(layout_manager) = unsafe { transcript_view.layoutManager() } {
        if let Some(container) = layout_manager.textContainers().firstObject() {
            container.setWidthTracksTextView(true);
        }
    }

    let scroll_view = NSScrollView::new(mtm);
    scroll_view.setHasVerticalScroller(true);
    // Shortened on the left for the thread sidebar and below by the direction and
    // provider-settings rows, so nothing overlaps.
    scroll_view.setFrame(NSRect::new(NSPoint::new(200.0, 104.0), NSSize::new(560.0, 432.0)));
    scroll_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    scroll_view.setDocumentView(Some(&transcript_view));
    content.addSubview(&scroll_view);

    // The status line: empty until the agent has something to report.
    let status_label = NSTextField::labelWithString(ns_string!(""), mtm);
    status_label.setFrame(NSRect::new(NSPoint::new(200.0, 540.0), NSSize::new(548.0, 16.0)));
    status_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&status_label);

    // The thread sidebar's header: one button per session directory sits under it,
    // repainted by `rebuild_session_sidebar` whenever the session list changes.
    let threads_label = NSTextField::labelWithString(ns_string!("Threads"), mtm);
    threads_label.setFrame(NSRect::new(NSPoint::new(12.0, 514.0), NSSize::new(176.0, 16.0)));
    content.addSubview(&threads_label);

    // The prompt field: Enter fires the same action as the Send button.
    let prompt_field = NSTextField::new(mtm);
    prompt_field.setEditable(true);
    prompt_field.setBezeled(true);
    prompt_field.setBordered(true);
    prompt_field.setDrawsBackground(true);
    prompt_field.setPlaceholderString(Some(ns_string!("Ask the agent…")));
    // Narrowed to leave room for the Build and Maintain buttons beside it.
    prompt_field.setFrame(NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(196.0, 24.0)));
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
    send_button.setFrame(NSRect::new(NSPoint::new(624.0, 10.0), NSSize::new(124.0, 28.0)));
    content.addSubview(&send_button);

    // The Build button: start one turn framed as a plan against the saved direction.
    // The agent surfaces each step as a task proposal, which raises the Accept/Decline
    // dialog; Accept runs the step in a fresh context and its changed files land on the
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
    build_button.setFrame(NSRect::new(NSPoint::new(216.0, 10.0), NSSize::new(76.0, 28.0)));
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
    cancel_button.setFrame(NSRect::new(NSPoint::new(308.0, 10.0), NSSize::new(76.0, 28.0)));
    cancel_button.setEnabled(false);
    content.addSubview(&cancel_button);

    // The Maintain button: start one turn framed as a workspace review. The agent
    // surfaces each fix as a task proposal, which raises the Accept/Decline dialog;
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
    maintain_button.setFrame(NSRect::new(NSPoint::new(392.0, 10.0), NSSize::new(92.0, 28.0)));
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
    new_session_button.setFrame(NSRect::new(NSPoint::new(492.0, 10.0), NSSize::new(124.0, 28.0)));
    content.addSubview(&new_session_button);

    // The direction row: the workspace's standing instructions, edited here and saved
    // above the prompt row. Save fires `saveDirection:`, which sends `set_direction`.
    let direction_field = NSTextField::new(mtm);
    direction_field.setEditable(true);
    direction_field.setBezeled(true);
    direction_field.setBordered(true);
    direction_field.setDrawsBackground(true);
    direction_field.setPlaceholderString(Some(ns_string!("Direction for this workspace (saved to .pi/direction.md)")));
    direction_field.setFrame(NSRect::new(NSPoint::new(12.0, 44.0), NSSize::new(620.0, 24.0)));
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
    save_direction_button.setFrame(NSRect::new(NSPoint::new(640.0, 42.0), NSSize::new(108.0, 28.0)));
    content.addSubview(&save_direction_button);

    // The provider-settings row: this workspace's endpoint and model, edited here and saved
    // above the direction row. Save fires `saveSettings:`, which sends `set_settings`; the agent
    // answers with `config`, which repaints the transcript's provider row.
    let base_url_field = NSTextField::new(mtm);
    base_url_field.setEditable(true);
    base_url_field.setBezeled(true);
    base_url_field.setBordered(true);
    base_url_field.setDrawsBackground(true);
    base_url_field.setPlaceholderString(Some(ns_string!("Provider base URL (saved to .pi/settings.json)")));
    base_url_field.setFrame(NSRect::new(NSPoint::new(12.0, 74.0), NSSize::new(300.0, 24.0)));
    base_url_field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&base_url_field);

    let model_field = NSTextField::new(mtm);
    model_field.setEditable(true);
    model_field.setBezeled(true);
    model_field.setBordered(true);
    model_field.setDrawsBackground(true);
    model_field.setPlaceholderString(Some(ns_string!("Model")));
    model_field.setFrame(NSRect::new(NSPoint::new(320.0, 74.0), NSSize::new(304.0, 24.0)));
    model_field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&model_field);

    // The Save settings button: both fields go to the agent in one `set_settings` request.
    // SAFETY: The delegate implements `saveSettings:`.
    let save_settings_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("Save settings"),
            Some(target),
            Some(sel!(saveSettings:)),
            mtm,
        )
    };
    save_settings_button.setFrame(NSRect::new(NSPoint::new(640.0, 72.0), NSSize::new(108.0, 28.0)));
    content.addSubview(&save_settings_button);
    // Keep the window alive and let closing it quit the app.
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    window.makeKeyAndOrderFront(None);
    ivars.window.set(window).expect("the window is stored once");
    ivars.transcript_view.set(transcript_view).expect("the transcript view is stored once");
    ivars.status_label.set(status_label).expect("the status label is stored once");
    ivars.prompt_field.set(prompt_field).expect("the prompt field is stored once");
    ivars.direction_field.set(direction_field).expect("the direction field is stored once");
    ivars.base_url_field.set(base_url_field).expect("the base URL field is stored once");
    ivars.model_field.set(model_field).expect("the model field is stored once");
    ivars.cancel_button.set(cancel_button).expect("the cancel button is stored once");

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // Activating is required when launching unbundled (as is done with Cargo).
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Repaint the transcript from the most recent session's recorded events, the
/// same log `agent-core` resumes from, so a relaunch continues the prior chat.
fn replay_prior_session(delegate: &AppDelegate) {
    if let Ok(root) = std::env::current_dir() {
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
    let Ok(root) = std::env::current_dir() else {
        return;
    };

    let target: &AnyObject = delegate;
    let mut y = 484.0;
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


/// Ask the operator to allow one tool call, blocking until the dialog is answered.
///
/// Allow is the first button, so it is also the default; anything else — Deny, or a
/// dialog dismissed without a choice — counts as no.
fn ask_approval(mtm: MainThreadMarker, name: &str, input: &str) -> bool {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("Allow the {name} tool?")));
    alert.setInformativeText(&NSString::from_str(input));
    alert.addButtonWithTitle(ns_string!("Allow"));
    alert.addButtonWithTitle(ns_string!("Deny"));

    alert.runModal() == NSAlertFirstButtonReturn
}

/// Ask the operator to accept one proposed task, blocking until the dialog is answered.
///
/// Accept is the first button, so it is also the default; anything else — Decline, or a
/// dialog dismissed without a choice — counts as no.
fn ask_proposal(mtm: MainThreadMarker, title: &str, description: &str) -> bool {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Accept the task proposal?"));
    alert.setInformativeText(&NSString::from_str(&format!("{title}\n\n{description}")));
    alert.addButtonWithTitle(ns_string!("Accept"));
    alert.addButtonWithTitle(ns_string!("Decline"));

    alert.runModal() == NSAlertFirstButtonReturn
}
/// Repaint the transcript and the status line from the current state.
fn render(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let state = ivars.state.borrow();

    if let Some(view) = ivars.transcript_view.get() {
        view.setString(&NSString::from_str(&transcript_text(state.transcript.rows())));
        // Scroll to the newest row.
        view.scrollRangeToVisible(NSRange::new(view.string().length(), 0));
    }

    if let Some(label) = ivars.status_label.get() {
        label.setStringValue(&NSString::from_str(state.status.as_deref().unwrap_or("")));
    }

    // The Cancel button lives only while a turn is streaming.
    if let Some(button) = ivars.cancel_button.get() {
        button.setEnabled(state.streaming_turn.is_some());
    }
}

/// Render the transcript rows as one line per row, oldest at the top.
fn transcript_text(rows: &[transcript::Row]) -> String {
    rows.iter().map(transcript_row_text).collect::<Vec<_>>().join("\n")
}

/// One transcript row as one line of text.
fn transcript_row_text(row: &transcript::Row) -> String {
    match row {
        transcript::Row::Prompt(prompt) => format!("» {prompt}"),
        transcript::Row::Assistant(reply) => reply.clone(),
        transcript::Row::ToolCall { name, input } => format!("tool_call {name} {input}"),
        transcript::Row::ToolResult { name, output } => format!("tool_result {name} {output}"),
        transcript::Row::Failure { error } => format!("turn_failed {error}"),
        transcript::Row::Cancelled => "turn_cancelled".to_string(),
        transcript::Row::Proposal { title, description } => format!("proposal: {title} — {description}"),
        transcript::Row::Direction(text) => format!("direction {text}"),
        transcript::Row::Config { base_url, model } => format!("config {base_url} {model}"),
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
            transcript_text(&rows),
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

        let rendered = transcript_text(&rows);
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

        let rendered = transcript_text(transcript.rows());
        assert!(rendered.contains("http://127.0.0.1:8080/v1"), "the row must show the endpoint: {rendered}");
        assert!(rendered.contains("strata-local"), "the row must show the model: {rendered}");
    }
}
