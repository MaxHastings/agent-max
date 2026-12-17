//! Thin native macOS AppKit shell hosting a single full-window `WKWebView`.
//!
//! All UI lives in embedded HTML/CSS/vanilla JS (`src/ui/{index.html,styles.css,app.js}`)
//! compiled straight into the binary via `include_str!`. AppKit owns only the window,
//! dark appearance, `NSOpenPanel` workspace picker, and the `WKScriptMessageHandler`
//! JSON bridge to the supervised `agent-core` child process.

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSAutoresizingMaskOptions, NSBackingStoreType, NSModalResponse,
    NSModalResponseOK, NSOpenPanel, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString, NSTimer,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler,
    WKUserContentController, WKWebView, WKWebViewConfiguration,
};
use pulldown_cmark::{html as md_html, Options as MdOptions, Parser as MdParser};
use serde_json::{json, Value};

use gui::{agent, auto, build, decision, maintain, session, transcript};
use protocol::{Event, WorktreeChange};

const DRAIN_INTERVAL: f64 = 0.05;
const MAX_AUTO_STEPS: u32 = 5;

const INDEX_HTML: &str = include_str!("ui/index.html");
const STYLES_CSS: &str = include_str!("ui/styles.css");
const APP_JS: &str = include_str!("ui/app.js");

fn main() {
    let mtm = MainThreadMarker::new().expect("the GUI must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);

    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable AppKit constant.
    let appearance = unsafe { NSAppearance::appearanceNamed(&NSAppearanceNameDarkAqua) }
        .expect("AppKit dark appearance must be available");
    app.setAppearance(Some(&appearance));

    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}

/// Bounded Autopilot-until-Fork state.
#[derive(Debug, Default)]
struct AutoState {
    active: bool,
    step: u32,
    builds_since_maintain: u32,
    phase: String,
    pending_proposal: Option<(u64, String, String)>,
}

/// Full UI state owned by the AppKit delegate on the main thread.
#[derive(Debug)]
struct UiState {
    workspace: Option<PathBuf>,
    active_session: Option<String>,
    transcript: transcript::Transcript,
    agent: Option<agent::Agent>,
    updates: Option<Receiver<agent::Update>>,
    streaming_turn: Option<u64>,
    web_loaded: bool,
    base_url: String,
    model: String,
    has_api_key: bool,
    auto_commit: bool,
    direction: String,
    status: Option<String>,
    terminal_status: String,
    terminal_text: String,
    changes: Vec<WorktreeChange>,
    review_error: Option<String>,
    review_dirty: bool,
    auto: AutoState,
    dismissed_decision_row: Option<usize>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            workspace: None,
            active_session: None,
            transcript: transcript::Transcript::default(),
            agent: None,
            updates: None,
            streaming_turn: None,
            web_loaded: false,
            base_url: String::new(),
            model: String::new(),
            has_api_key: false,
            auto_commit: true,
            direction: String::new(),
            status: None,
            terminal_status: "idle".to_string(),
            terminal_text: String::new(),
            changes: Vec::new(),
            review_error: None,
            review_dirty: false,
            auto: AutoState::default(),
            dismissed_decision_row: None,
        }
    }
}

#[derive(Default)]
struct DelegateIvars {
    state: RefCell<UiState>,
    window: OnceCell<Retained<NSWindow>>,
    webview: OnceCell<Retained<WKWebView>>,
    drain_timer: OnceCell<Retained<NSTimer>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let root = std::env::current_dir().ok().filter(|p| p != Path::new("/"))
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
            {
                let mut state = self.ivars().state.borrow_mut();
                state.workspace = root.clone();
                if let Some(ref dir) = root {
                    state.active_session = session::latest_session(dir);
                    session::replay_latest(dir, &mut state.transcript);
                }
            }
            build_window(self);
            start_agent(self);
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            if let Some(handle) = &self.ivars().state.borrow().agent {
                handle.shutdown();
            }
        }
    }

    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    unsafe impl WKNavigationDelegate for AppDelegate {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish_navigation(&self, _view: &WKWebView, _nav: Option<&WKNavigation>) {
            self.ivars().state.borrow_mut().web_loaded = true;
            render(self);
        }
    }

    unsafe impl WKScriptMessageHandler for AppDelegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive_script_message(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
        ) {
            let body = unsafe { message.body() };
            let json_str = if let Ok(ns_str) = body.downcast::<NSString>() {
                ns_str.to_string()
            } else {
                String::new()
            };
            if let Ok(val) = serde_json::from_str::<Value>(&json_str) {
                handle_ui_message(self, &val);
            }
        }
    }

    impl AppDelegate {
        #[unsafe(method(drainAgent:))]
        fn drain_agent(&self, _timer: &NSTimer) {
            drain_updates(self);
        }
    }
);

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars::default());
        unsafe { msg_send![super(this), init] }
    }
}

/// Assemble the single embedded HTML document with inline CSS and JS.
fn shell_document() -> String {
    INDEX_HTML
        .replace("/*__STYLES__*/", STYLES_CSS)
        .replace("/*__SCRIPT__*/", APP_JS)
}

fn build_window(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let ivars = delegate.ivars();

    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let frame = NSRect::new(NSPoint::new(140.0, 100.0), NSSize::new(1180.0, 780.0));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(ns_string!("Pi-Max"));
    window.setMinSize(NSSize::new(820.0, 560.0));
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));

    let content = window.contentView().expect("window must have a contentView");
    let bounds = content.bounds();

    let controller = unsafe { WKUserContentController::new(mtm) };
    let handler = ProtocolObject::from_ref(delegate);
    unsafe {
        controller.addScriptMessageHandler_name(handler, ns_string!("pi"));
    }

    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    unsafe { config.setUserContentController(&controller) };

    let webview = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), bounds, &config)
    };
    webview.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    unsafe { webview.setNavigationDelegate(Some(ProtocolObject::from_ref(delegate))) };

    let html = NSString::from_str(&shell_document());
    unsafe {
        let _ = webview.loadHTMLString_baseURL(&html, None);
    }

    content.addSubview(&webview);
    window.makeKeyAndOrderFront(None);

    let _ = ivars.window.set(window);
    let _ = ivars.webview.set(webview);

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

fn start_agent(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let workspace = ivars.state.borrow().workspace.clone();
    let (tx, rx) = channel::<agent::Update>();

    let started = agent::resolve_binary()
        .ok_or_else(|| agent::MISSING_BINARY.to_string())
        .and_then(|bin| match workspace.as_deref() {
            Some(root) => agent::start_in(&bin, root, tx),
            None => agent::start(&bin, tx),
        });

    {
        let mut state = ivars.state.borrow_mut();
        match started {
            Ok(handle) => {
                handle.list_changes();
                state.agent = Some(handle);
                state.updates = Some(rx);
                state.status = None;
            }
            Err(err) => {
                state.agent = None;
                state.updates = None;
                state.status = Some(err);
            }
        }
    }

    if ivars.drain_timer.get().is_none() {
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                DRAIN_INTERVAL,
                delegate,
                sel!(drainAgent:),
                None,
                true,
            )
        };
        let _ = ivars.drain_timer.set(timer);
    }
    render(delegate);
}

fn switch_workspace(delegate: &AppDelegate, new_root: PathBuf) {
    let ivars = delegate.ivars();
    {
        let mut state = ivars.state.borrow_mut();
        if let Some(old) = state.agent.take() {
            old.shutdown();
        }
        state.updates = None;
        state.streaming_turn = None;
        state.workspace = Some(new_root.clone());
        state.transcript = transcript::Transcript::default();
        state.active_session = session::latest_session(&new_root);
        session::replay_latest(&new_root, &mut state.transcript);
        state.direction.clear();
        state.terminal_text.clear();
        state.terminal_status = "idle".to_string();
        state.changes.clear();
        state.review_error = None;
        state.review_dirty = true;
        state.auto = AutoState::default();
        state.dismissed_decision_row = None;
        state.status = None;
    }
    start_agent(delegate);
}

fn open_workspace_dialog(delegate: &AppDelegate) {
    let mtm = delegate.mtm();
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    let response: NSModalResponse = panel.runModal();
    if response == NSModalResponseOK {
        if let Some(url) = panel.URL() {
            if let Some(path) = url.path() {
                switch_workspace(delegate, PathBuf::from(path.to_string()));
            }
        }
    }
}

fn handle_ui_message(delegate: &AppDelegate, msg: &Value) {
    let kind = msg["kind"].as_str().unwrap_or("");
    let ivars = delegate.ivars();

    match kind {
        "open_workspace" => {
            open_workspace_dialog(delegate);
            return;
        }
        "send" => {
            let prompt = msg["prompt"].as_str().unwrap_or("").trim().to_string();
            if prompt.is_empty() {
                return;
            }
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_turn(&prompt);
            } else {
                state.status = Some("agent-core is not running".to_string());
            }
        }
        "cancel" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            if let (Some(handle), Some(turn_id)) = (state.agent.clone(), state.streaming_turn) {
                handle.cancel(turn_id);
            }
        }
        "build" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_discovery(&build::prompt(), true);
            }
        }
        "maintain" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_discovery(&maintain::prompt(), true);
            }
        }
        "auto" => {
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                state.auto = AutoState {
                    active: true,
                    step: 1,
                    builds_since_maintain: 0,
                    phase: format!("Step 1/{MAX_AUTO_STEPS} · Discovering next step…"),
                    pending_proposal: None,
                };
                handle.start_discovery(&auto::prompt(), true);
            }
        }
        "pause_auto" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            state.status = Some("Auto paused.".to_string());
        }
        "new_session" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            state.dismissed_decision_row = None;
            if let Some(handle) = state.agent.clone() {
                handle.new_session();
            }
        }
        "open_session" => {
            if let Some(sid) = msg["session_id"].as_str() {
                let mut state = ivars.state.borrow_mut();
                state.auto.active = false;
                state.dismissed_decision_row = None;
                if let Some(handle) = state.agent.clone() {
                    handle.open_session(sid);
                }
            }
        }
        "save_direction" => {
            let text = msg["text"].as_str().unwrap_or("").to_string();
            let mut state = ivars.state.borrow_mut();
            state.direction = text.clone();
            if let Some(handle) = state.agent.clone() {
                handle.set_direction(&text);
                state.status = Some("Direction saved to .pi/direction.md".to_string());
            }
        }
        "save_settings" => {
            let base_url = msg["base_url"].as_str().unwrap_or("").to_string();
            let model = msg["model"].as_str().unwrap_or("").to_string();
            let api_key = msg["api_key"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let auto_commit = msg["auto_commit"].as_bool();
            let mut state = ivars.state.borrow_mut();
            if let Some(ac) = auto_commit {
                state.auto_commit = ac;
            }
            if let Some(handle) = state.agent.clone() {
                handle.set_settings(&base_url, &model);
                handle.update_preferences(api_key, auto_commit);
                state.status = Some("Settings saved.".to_string());
            }
        }
        "another_suggestion" => {
            let mut state = ivars.state.borrow_mut();
            state.auto.active = false;
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_discovery(
                    "Given the same context, suggest one different next step via propose_task \
                     (only ONE call), or output a Decision block if a major one-way-door choice is unsettled. \
                     Do not write to the workspace and do not run commands.",
                    false,
                );
            }
        }
        "approval" => {
            let call_id = msg["call_id"].as_str().unwrap_or("");
            let approved = msg["approved"].as_bool().unwrap_or(false);
            let mut state = ivars.state.borrow_mut();
            if state.transcript.decide_approval(call_id, approved) {
                if let Some(handle) = state.agent.clone() {
                    handle.answer_approval(call_id, approved);
                }
            }
        }
        "proposal" => {
            let row_index = msg["row_index"].as_u64().unwrap_or(0) as usize;
            let accepted = msg["accepted"].as_bool().unwrap_or(false);
            let mut state = ivars.state.borrow_mut();
            let proposal = match state.transcript.rows().get(row_index) {
                Some(transcript::Row::Proposal { turn_id, title, description, decision: None }) => {
                    Some((*turn_id, title.clone(), description.clone()))
                }
                _ => None,
            };
            if let Some((turn_id, title, description)) = proposal {
                if state.transcript.decide_proposal(turn_id, &title, &description, accepted) {
                    if accepted {
                        if let Some(handle) = state.agent.clone() {
                            handle.run_approved_task(&title, &description);
                        }
                    } else {
                        state.status = Some(format!("Declined: {title}"));
                    }
                }
            }
        }
        "decision_continue" => {
            let answers: Vec<(String, String)> = msg["answers"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let q = item["question"].as_str()?.trim().to_string();
                            let a = item["answer"].as_str()?.trim().to_string();
                            if q.is_empty() || a.is_empty() { None } else { Some((q, a)) }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let add_to_dir = msg["add_to_direction"].as_bool().unwrap_or(false);
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                if add_to_dir && !answers.is_empty() {
                    let mut updated = state.direction.trim_end().to_string();
                    for (q, a) in &answers {
                        updated.push_str(&format!("\n- {q}: {a}"));
                    }
                    state.direction = updated.clone();
                    handle.set_direction(&updated);
                }
                let reply = decision::format_decision_reply(&answers);
                handle.start_discovery(&reply, false);
            }
        }
        "decision_dig_deeper" => {
            let question = msg["question"].as_str().unwrap_or("");
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_discovery(&decision::dig_deeper_prompt(question), false);
            }
        }
        "decision_let_pi_decide" => {
            let questions: Vec<String> = msg["questions"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_discovery(&decision::let_pi_decide_prompt(&questions), false);
            }
        }
        "list_changes" => {
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.list_changes();
            }
        }
        "stage_file" => {
            if let Some(path) = msg["path"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.stage_file(path);
                }
            }
        }
        "unstage_file" => {
            if let Some(path) = msg["path"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.unstage_file(path);
                }
            }
        }
        "terminal_input" => {
            if let Some(text) = msg["text"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.terminal_input(text);
                }
            }
        }
        _ => {}
    }

    render(delegate);
}

fn drain_updates(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let mut pending = Vec::new();
    {
        let state = ivars.state.borrow();
        let Some(rx) = state.updates.as_ref() else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(upd) => pending.push(upd),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
    }
    if pending.is_empty() {
        return;
    }

    for update in pending {
        apply_update(delegate, update);
    }
    render(delegate);
}

fn apply_update(delegate: &AppDelegate, update: agent::Update) {
    let mut state = delegate.ivars().state.borrow_mut();
    match update {
        agent::Update::Event(event) => {
            state.transcript.apply(&event);
            match event {
                Event::TurnStarted { turn_id, .. } => {
                    state.streaming_turn = Some(turn_id);
                }
                Event::Config { base_url, model } => {
                    state.base_url = base_url;
                    state.model = model;
                }
                Event::Preferences { has_api_key, auto_commit } => {
                    state.has_api_key = has_api_key;
                    state.auto_commit = auto_commit;
                }
                Event::Direction { text } => {
                    state.direction = text;
                }
                Event::SessionStarted { session_id } => {
                    state.active_session = Some(session_id.clone());
                    state.transcript = transcript::Transcript::default();
                    if let Some(root) = state.workspace.clone() {
                        session::replay_session(&root, &session_id, &mut state.transcript);
                    }
                    state.dismissed_decision_row = None;
                }
                Event::FilesChanged { files, .. } => {
                    state.status = Some(format!("Changed: {}", files.join(", ")));
                    if let Some(handle) = state.agent.clone() {
                        handle.list_changes();
                    }
                }
                Event::CommitResult { hash, subject, error } => {
                    if let Some(err) = error {
                        state.status = Some(format!("Commit skipped: {err}"));
                    } else if let (Some(h), Some(s)) = (hash, subject) {
                        state.status = Some(format!("Committed {h} · {s}"));
                        if let Some(handle) = state.agent.clone() {
                            handle.list_changes();
                        }
                    }
                }
                Event::WorktreeChanges { changes, error } => {
                    state.changes = changes;
                    state.review_error = error;
                    state.review_dirty = true;
                }
                Event::TerminalStarted => {
                    state.terminal_status = "running".to_string();
                }
                Event::TerminalOutput { text } => {
                    state.terminal_text = text;
                }
                Event::TerminalExited { code } => {
                    state.terminal_status = format!("exited ({code})");
                }
                Event::Proposal { turn_id, title, description } => {
                    if state.auto.active {
                        state.auto.pending_proposal = Some((turn_id, title, description));
                    }
                }
                Event::TurnCompleted { .. } => {
                    state.streaming_turn = None;
                    advance_auto_loop(&mut state);
                }
                Event::TurnFailed { error, .. } => {
                    state.streaming_turn = None;
                    if state.auto.active {
                        state.auto.active = false;
                        state.status = Some(format!("Auto paused: {error}"));
                    }
                }
                Event::TurnCancelled { .. } => {
                    state.streaming_turn = None;
                    if state.auto.active {
                        state.auto.active = false;
                        state.status = Some("Auto paused (cancelled).".to_string());
                    }
                }
                _ => {}
            }
        }
        agent::Update::Failed(msg) => {
            state.streaming_turn = None;
            state.auto.active = false;
            state.status = Some(msg);
        }
        agent::Update::Exited(status) => {
            state.streaming_turn = None;
            state.auto.active = false;
            state.status = Some(format!("agent-core exited ({status})"));
        }
    }
}

/// Advance bounded Auto ("Autopilot until Fork"):
/// - Pauses immediately if the last assistant reply surfaced a `Decision:` fork.
/// - Accepts a pending `Proposal` and runs it in a fresh context.
/// - Otherwise advances to the next Build (or Maintain every 3rd build) up to `MAX_AUTO_STEPS`.
fn advance_auto_loop(state: &mut UiState) {
    if !state.auto.active {
        return;
    }

    // Pause immediately on any structured Decision Card fork.
    if !active_decision_forks(state).is_empty() {
        state.auto.active = false;
        state.status = Some("Auto paused — decision needed.".to_string());
        return;
    }

    let Some(handle) = state.agent.clone() else {
        state.auto.active = false;
        return;
    };

    if let Some((turn_id, title, description)) = state.auto.pending_proposal.take() {
        state.transcript.decide_proposal(turn_id, &title, &description, true);
        state.auto.phase = format!(
            "Step {}/{MAX_AUTO_STEPS} · Running: {title}",
            state.auto.step
        );
        handle.run_approved_task(&title, &description);
        return;
    }

    if state.auto.step >= MAX_AUTO_STEPS {
        state.auto.active = false;
        state.status = Some(format!("Auto completed {MAX_AUTO_STEPS}/{MAX_AUTO_STEPS} steps."));
        return;
    }

    state.auto.step += 1;
    state.auto.builds_since_maintain += 1;
    if state.auto.builds_since_maintain >= 3 {
        state.auto.builds_since_maintain = 0;
        state.auto.phase = format!("Step {}/{MAX_AUTO_STEPS} · Periodic Maintain…", state.auto.step);
        handle.start_discovery(&maintain::prompt(), true);
    } else {
        state.auto.phase = format!("Step {}/{MAX_AUTO_STEPS} · Discovering next step…", state.auto.step);
        handle.start_discovery(&auto::prompt(), true);
    }
}

fn active_decision_forks(state: &UiState) -> Vec<decision::DecisionFork> {
    if state.streaming_turn.is_some() {
        return Vec::new();
    }
    let rows = state.transcript.rows();
    let Some((idx, row)) = rows.iter().enumerate().rev().find(|(_, r)| matches!(r, transcript::Row::Assistant(_))) else {
        return Vec::new();
    };
    if state.dismissed_decision_row.is_some_and(|d| d > idx) {
        return Vec::new();
    }
    if let transcript::Row::Assistant(text) = row {
        decision::parse_decisions(text)
    } else {
        Vec::new()
    }
}

fn render(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let Some(webview) = ivars.webview.get() else {
        return;
    };

    let (state_json, rows_json) = {
        let mut state = ivars.state.borrow_mut();
        if !state.web_loaded {
            return;
        }

        let workspace_name = state
            .workspace
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Pi-Max".to_string());

        let threads: Vec<Value> = state
            .workspace
            .as_deref()
            .map(session::list_session_summaries)
            .unwrap_or_default()
            .into_iter()
            .map(|s| json!({ "id": s.id, "title": s.title }))
            .collect();

        let config_label = match (state.model.trim(), state.base_url.trim()) {
            ("", "") => "Not configured".to_string(),
            (m, "") => m.to_string(),
            ("", u) => u.to_string(),
            (m, _) => m.to_string(),
        };

        let forks = active_decision_forks(&state);
        let review_updated = state.review_dirty;
        state.review_dirty = false;

        let payload = json!({
            "workspace_name": workspace_name,
            "threads": threads,
            "active_session": state.active_session,
            "config_label": config_label,
            "base_url": state.base_url,
            "model": state.model,
            "has_api_key": state.has_api_key,
            "auto_commit": state.auto_commit,
            "direction": state.direction,
            "streaming": state.streaming_turn.is_some(),
            "auto_active": state.auto.active,
            "auto_label": state.auto.phase,
            "status": state.status,
            "terminal_status": state.terminal_status,
            "terminal_text": state.terminal_text,
            "review_updated": review_updated,
            "changes": state.changes,
            "review_error": state.review_error,
            "decision_forks": decision::forks_to_json(&forks),
        });

        let rows = render_rows(state.transcript.rows());

        (payload.to_string(), Value::Array(rows).to_string())
    };

    let js = format!("window.piApp && (window.piApp.applyState({state_json}), window.piApp.patchTranscript({rows_json}));");
    let ns_js = NSString::from_str(&js);
    unsafe {
        webview.evaluateJavaScript_completionHandler(&ns_js, None);
    }
}

/// Render transcript rows, pairing adjacent `ToolCall` + `ToolResult` with the same tool name
/// into one clean collapsible card so finished tools never leave a stale `running` row behind.
fn render_rows(rows: &[transcript::Row]) -> Vec<Value> {
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        // Hide internal `propose_task` tool plumbing — the Suggested Task card itself is the UI.
        match &rows[i] {
            transcript::Row::ToolCall { name, .. } | transcript::Row::ToolResult { name, .. }
                if name == "propose_task" =>
            {
                i += 1;
                continue;
            }
            _ => {}
        }

        if let (
            transcript::Row::ToolCall { name, input },
            Some(transcript::Row::ToolResult { name: res_name, output }),
        ) = (&rows[i], rows.get(i + 1))
        {
            if name == res_name {
                let target = tool_arg_preview(input);
                let label = if target.is_empty() {
                    escape_html(name)
                } else {
                    format!("{} <span class=\"muted\">{}</span>", escape_html(name), escape_html(&target))
                };
                out.push(json!({
                    "kind": "tool_result",
                    "sig": format!("tp:{i}:{name}:{}:{}", input.len(), output.len()),
                    "html": format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{label}</summary><pre class=\"tool-body\">{}\n\n{}</pre></details>",
                        escape_html(input),
                        escape_html(output)
                    ),
                }));
                i += 2;
                continue;
            }
        }
        out.push(render_row(i, &rows[i]));
        i += 1;
    }
    out
}

fn tool_arg_preview(input: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(input) else {
        return String::new();
    };
    for key in ["path", "command", "title"] {
        if let Some(s) = val.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let preview: String = trimmed.chars().take(60).collect();
                return preview;
            }
        }
    }
    String::new()
}

fn render_row(idx: usize, row: &transcript::Row) -> Value {
    match row {
        transcript::Row::Prompt(text) => {
            let display = if text.starts_with("Build the next step for this workspace.") {
                "Build"
            } else if text.starts_with("Maintain this workspace.") {
                "Maintain"
            } else if text.starts_with("Run the auto direction loop") {
                "Auto"
            } else if text.starts_with("Given the same context, suggest one different next step") {
                "Suggest another"
            } else {
                text.as_str()
            };
            json!({
                "kind": "prompt",
                "sig": format!("p:{idx}:{}", display.len()),
                "html": escape_html(display),
            })
        }
        transcript::Row::Assistant(text) => {
            let mut html = String::new();
            let parser = MdParser::new_ext(text, MdOptions::ENABLE_STRIKETHROUGH | MdOptions::ENABLE_TABLES);
            md_html::push_html(&mut html, parser);
            json!({
                "kind": "assistant",
                "sig": format!("a:{idx}:{}", text.len()),
                "html": html,
            })
        }
        transcript::Row::ToolCall { name, input } => json!({
            "kind": "tool_call",
            "sig": format!("tc:{idx}:{name}:{}", input.len()),
            "html": format!(
                "<details><summary><span class=\"tool-dot running\"></span>{name} <span class=\"muted\">running</span></summary><pre class=\"tool-body\">{}</pre></details>",
                escape_html(input)
            ),
        }),
        transcript::Row::ToolResult { name, output } => json!({
            "kind": "tool_result",
            "sig": format!("tr:{idx}:{name}:{}", output.len()),
            "html": format!(
                "<details><summary><span class=\"tool-dot done\"></span>{name} <span class=\"muted\">done</span></summary><pre class=\"tool-body\">{}</pre></details>",
                escape_html(output)
            ),
        }),
        transcript::Row::Diff { path, diff } => json!({
            "kind": "diff",
            "sig": format!("d:{idx}:{path}:{}", diff.len()),
            "html": format!(
                "<div class=\"diff-card\"><div class=\"diff-card-header\"><span>{}</span></div><pre class=\"diff-body\">{}</pre></div>",
                escape_html(path),
                render_diff_html(diff)
            ),
        }),
        transcript::Row::Approval { call_id, name, input, decision, .. } => {
            let footer = match decision {
                None => format!(
                    "<div class=\"dc-actions\"><button class=\"btn-primary btn-sm\" data-action=\"allow\" data-call-id=\"{}\">Allow</button><button class=\"btn-ghost btn-sm\" data-action=\"deny\" data-call-id=\"{}\">Deny</button></div>",
                    escape_html(call_id),
                    escape_html(call_id)
                ),
                Some(transcript::Decision::Allow) => "<div class=\"dc-resolved\">Allowed</div>".to_string(),
                Some(_) => "<div class=\"dc-resolved\">Denied</div>".to_string(),
            };
            json!({
                "kind": "approval",
                "sig": format!("ap:{idx}:{call_id}:{decision:?}"),
                "html": format!(
                    "<div class=\"decision-card\"><div class=\"dc-kicker\">Approval required</div><div class=\"dc-question\">Run <code>{}</code>?</div><pre class=\"tool-body\">{}</pre>{footer}</div>",
                    escape_html(name),
                    escape_html(input)
                ),
            })
        }
        transcript::Row::Proposal { title, description, decision, .. } => {
            let footer = match decision {
                None => format!(
                    "<div class=\"dc-actions\"><button class=\"btn-primary btn-sm\" data-action=\"accept\" data-row-index=\"{idx}\">Accept task</button><button class=\"btn-ghost btn-sm\" data-action=\"another\">Suggest another</button><button class=\"btn-ghost btn-sm\" data-action=\"decline\" data-row-index=\"{idx}\">Decline</button></div>"
                ),
                Some(transcript::Decision::Accept) => "<div class=\"dc-resolved\">Accepted — running in fresh context</div>".to_string(),
                Some(_) => "<div class=\"dc-resolved\">Declined</div>".to_string(),
            };
            json!({
                "kind": "proposal",
                "sig": format!("pr:{idx}:{decision:?}:{}", title.len()),
                "html": format!(
                    "<div class=\"decision-card\"><div class=\"dc-kicker\">Suggested task</div><div class=\"dc-question\">{}</div><div class=\"dc-option-detail\">{}</div>{footer}</div>",
                    escape_html(title),
                    escape_html(description)
                ),
            })
        }
        transcript::Row::Failure { error } => json!({
            "kind": "failure",
            "sig": format!("f:{idx}:{}", error.len()),
            "html": escape_html(error),
        }),
        transcript::Row::Cancelled => json!({
            "kind": "cancelled",
            "sig": format!("c:{idx}"),
            "html": "Turn cancelled.",
        }),
        transcript::Row::Direction(_) => json!({
            "kind": "direction",
            "sig": format!("dir:{idx}"),
            "html": "",
        }),
    }
}

fn render_diff_html(diff: &str) -> String {
    diff.lines()
        .map(|line| {
            let cls = if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff --git")
                || line.starts_with("new file")
                || line.starts_with("index ")
            {
                "meta"
            } else if line.starts_with("@@") {
                "hunk"
            } else if line.starts_with('+') {
                "add"
            } else if line.starts_with('-') {
                "del"
            } else {
                ""
            };
            format!("<span class=\"diff-line {cls}\">{}</span>", escape_html(line))
        })
        .collect()
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_shell_document_inlines_css_and_js() {
        let doc = shell_document();
        assert!(doc.contains("id=\"sidebar\""));
        assert!(doc.contains("id=\"config-pill\""));
        assert!(doc.contains("id=\"review-view\""));
        assert!(doc.contains("id=\"terminal-drawer\""));
        assert!(doc.contains("id=\"settings-modal\""));
        assert!(doc.contains("window.piApp"));
        assert!(!doc.contains("/*__STYLES__*/"));
        assert!(!doc.contains("/*__SCRIPT__*/"));
    }
}
