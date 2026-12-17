//! The windowed GUI: a minimal AppKit window fed by the `agent-core` child process.
//!
//! The window is a transcript — streamed assistant text and tool rows — over a
//! prompt field, plus a status line for anything the agent reports outside the
//! protocol. Agent events arrive from the child's stdout reader thread and are
//! drained onto the main thread by a timer. At launch the transcript is
//! repainted from the most recent `.pi/sessions/<id>/events.ndjson`, the same
//! log `agent-core` resumes from, so a relaunch continues the prior chat.

use std::cell::OnceCell;
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSButton, NSScrollView, NSTextField, NSTextView, NSWindow, NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSString, NSSize, NSTimer,
};

use gui::{agent, session, transcript};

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
            loop {
                match receiver.try_recv() {
                    Ok(agent::Update::Event(event)) => {
                        ivars.state.borrow_mut().transcript.apply(&event);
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
    scroll_view.setFrame(NSRect::new(NSPoint::new(0.0, 48.0), NSSize::new(760.0, 488.0)));
    scroll_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    scroll_view.setDocumentView(Some(&transcript_view));
    content.addSubview(&scroll_view);

    // The status line: empty until the agent has something to report.
    let status_label = NSTextField::labelWithString(ns_string!(""), mtm);
    status_label.setFrame(NSRect::new(NSPoint::new(12.0, 540.0), NSSize::new(736.0, 16.0)));
    status_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    content.addSubview(&status_label);

    // The prompt field: Enter fires the same action as the Send button.
    let prompt_field = NSTextField::new(mtm);
    prompt_field.setEditable(true);
    prompt_field.setBezeled(true);
    prompt_field.setBordered(true);
    prompt_field.setDrawsBackground(true);
    prompt_field.setPlaceholderString(Some(ns_string!("Ask the agent…")));
    prompt_field.setFrame(NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(620.0, 24.0)));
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
    send_button.setFrame(NSRect::new(NSPoint::new(640.0, 10.0), NSSize::new(108.0, 28.0)));
    content.addSubview(&send_button);

    // Keep the window alive and let closing it quit the app.
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    window.makeKeyAndOrderFront(None);
    ivars.window.set(window).expect("the window is stored once");
    ivars.transcript_view.set(transcript_view).expect("the transcript view is stored once");
    ivars.status_label.set(status_label).expect("the status label is stored once");
    ivars.prompt_field.set(prompt_field).expect("the prompt field is stored once");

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
}
