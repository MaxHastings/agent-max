//! Thin native macOS AppKit shell hosting a single full-window `WKWebView`.
//!
//! All UI lives in embedded HTML/CSS/vanilla JS (`src/ui/{index.html,styles.css,app.js}`)
//! compiled straight into the binary via `include_str!`. AppKit owns only the window,
//! dark appearance, `NSOpenPanel` workspace picker, and the `WKScriptMessageHandler`
//! JSON bridge to the supervised `agent-core` child process.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSAutoresizingMaskOptions, NSBackingStoreType, NSEventModifierFlags,
    NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSWindow,
    NSWindowDelegate, NSWindowStyleMask,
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
use protocol::{Event, PlanStep, WorktreeChange};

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
    turn_started_at: Option<Instant>,
    turn_durations: HashMap<usize, u64>,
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
    files: Vec<String>,
    files_dirty: bool,
    file_view_path: Option<String>,
    file_view_content: Option<String>,
    file_view_error: Option<String>,
    file_content_dirty: bool,
    recent_workspaces: Vec<PathBuf>,
    auto: AutoState,
    plan_steps: Vec<PlanStep>,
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
            turn_started_at: None,
            turn_durations: HashMap::new(),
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
            files: Vec::new(),
            files_dirty: false,
            file_view_path: None,
            file_view_content: None,
            file_view_error: None,
            file_content_dirty: false,
            recent_workspaces: Vec::new(),
            auto: AutoState::default(),
            plan_steps: Vec::new(),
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
                state.recent_workspaces = load_recent_workspaces();
                if let Some(ref dir) = root {
                    record_recent_workspace(&mut state.recent_workspaces, dir);
                    state.active_session = session::latest_session(dir);
                    session::replay_latest(dir, &mut state.transcript);
                }
                state.workspace = root;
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
    setup_main_menu(mtm, &app);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Install a standard macOS App + Edit menu so Cmd+C/V/X/A/Z/Q route through the responder chain
/// into WKWebView inputs, transcript selections, and modals.
fn setup_main_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let main_menu = NSMenu::new(mtm);

    // App menu (Quit Cmd+Q)
    let app_menu_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Pi-Max"));
    let quit_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Quit Pi-Max"),
            Some(sel!(terminate:)),
            ns_string!("q"),
        )
    };
    app_menu.addItem(&quit_item);
    app_menu_item.setSubmenu(Some(&app_menu));
    main_menu.addItem(&app_menu_item);

    // Edit menu (Undo, Redo, Cut, Copy, Paste, Select All)
    let edit_menu_item = NSMenuItem::new(mtm);
    let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));

    let items: [(&str, objc2::runtime::Sel, &str, bool); 6] = [
        ("Undo", sel!(undo:), "z", false),
        ("Redo", sel!(redo:), "z", true),
        ("Cut", sel!(cut:), "x", false),
        ("Copy", sel!(copy:), "c", false),
        ("Paste", sel!(paste:), "v", false),
        ("Select All", sel!(selectAll:), "a", false),
    ];
    for (title, action, key, shift) in items {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        if shift {
            item.setKeyEquivalentModifierMask(
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            );
        }
        edit_menu.addItem(&item);
    }

    edit_menu_item.setSubmenu(Some(&edit_menu));
    main_menu.addItem(&edit_menu_item);
    app.setMainMenu(Some(&main_menu));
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
        record_recent_workspace(&mut state.recent_workspaces, &new_root);
        state.transcript = transcript::Transcript::default();
        state.turn_durations.clear();
        state.active_session = session::latest_session(&new_root);
        session::replay_latest(&new_root, &mut state.transcript);
        state.direction.clear();
        state.terminal_text.clear();
        state.terminal_status = "idle".to_string();
        state.changes.clear();
        state.review_error = None;
        state.review_dirty = true;
        state.files.clear();
        state.files_dirty = true;
        state.file_view_path = None;
        state.file_view_content = None;
        state.file_view_error = None;
        state.file_content_dirty = true;
        state.auto = AutoState::default();
        state.plan_steps.clear();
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
        "switch_workspace" => {
            if let Some(path) = msg["path"].as_str() {
                let pb = PathBuf::from(path);
                if pb.is_dir() {
                    switch_workspace(delegate, pb);
                    return;
                }
            }
        }
        "delete_session" => {
            if let Some(sid) = msg["session_id"].as_str() {
                if !sid.is_empty() && !sid.contains('/') && !sid.contains("..") {
                    let mut state = ivars.state.borrow_mut();
                    if let Some(ref root) = state.workspace {
                        let target = root.join(".pi").join("sessions").join(sid);
                        let _ = std::fs::remove_dir_all(&target);
                        if state.active_session.as_deref() == Some(sid) {
                            if let Some(handle) = state.agent.clone() {
                                handle.new_session();
                            }
                        }
                    }
                }
            }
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
        "send_with_images" => {
            let prompt = msg["prompt"].as_str().unwrap_or("").trim().to_string();
            let images: Vec<String> = msg["images"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if prompt.is_empty() && images.is_empty() {
                return;
            }
            let mut state = ivars.state.borrow_mut();
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                handle.start_turn_with_images(&prompt, images);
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
        "save_preset" => {
            let name = msg["name"].as_str().unwrap_or("").trim().to_string();
            let base_url = msg["base_url"].as_str().unwrap_or("").trim().to_string();
            let model = msg["model"].as_str().unwrap_or("").trim().to_string();
            let api_key = msg["api_key"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            if !name.is_empty() {
                save_provider_preset(&name, &base_url, &model, api_key.as_deref());
                ivars.state.borrow_mut().status = Some(format!("Saved preset: {name}"));
            }
        }
        "apply_preset" => {
            if let Some(name) = msg["name"].as_str() {
                if let Some((base_url, model, api_key)) = find_provider_preset(name) {
                    let mut state = ivars.state.borrow_mut();
                    if let Some(handle) = state.agent.clone() {
                        handle.set_settings(&base_url, &model);
                        handle.update_preferences(api_key.as_deref(), None);
                        state.status = Some(format!("Switched preset: {name}"));
                    }
                }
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
        "stage_all" => {
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.stage_all();
            }
        }
        "unstage_all" => {
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.unstage_all();
            }
        }
        "discard_file" => {
            if let Some(path) = msg["path"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.discard_file(path);
                }
            }
        }
        "commit_task" => {
            let message = msg["message"].as_str().unwrap_or("Update workspace changes");
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.commit_task(message);
            }
        }
        "undo_last_commit" => {
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.undo_last_commit();
            }
        }
        "list_files" => {
            if let Some(handle) = ivars.state.borrow().agent.clone() {
                handle.list_files();
            }
        }
        "read_file" => {
            if let Some(path) = msg["path"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.read_file(path);
                }
            }
        }
        "open_file_external" => {
            if let Some(path) = msg["path"].as_str() {
                if !path.starts_with('/') && !path.split('/').any(|p| p == "..") {
                    if let Some(root) = ivars.state.borrow().workspace.clone() {
                        let _ = Command::new("open").arg(root.join(path)).spawn();
                    }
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
                    state.turn_started_at = Some(Instant::now());
                    state.status = None;
                    state.plan_steps.clear();
                }
                Event::PlanUpdated { steps, .. } => {
                    state.plan_steps = steps;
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
                    state.turn_durations.clear();
                    state.plan_steps.clear();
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
                Event::FileTree { files } => {
                    state.files = files;
                    state.files_dirty = true;
                }
                Event::FileContent { path, content, error } => {
                    state.file_view_path = Some(path);
                    state.file_view_content = content;
                    state.file_view_error = error;
                    state.file_content_dirty = true;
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
                Event::ApprovalRequest { call_id, .. } => {
                    // Match Electron Pi-Max / pi-mono: normal chat & task turns run tools autonomously
                    // without stalling on per-call Allow/Deny popups (Stop/Esc cancels immediately).
                    if state.transcript.decide_approval(&call_id, true) {
                        if let Some(handle) = state.agent.clone() {
                            handle.answer_approval(&call_id, true);
                        }
                    }
                }
                Event::Proposal { turn_id, title, description } => {
                    if state.auto.active {
                        state.auto.pending_proposal = Some((turn_id, title, description));
                    }
                }
                Event::TurnCompleted { .. } => {
                    state.streaming_turn = None;
                    if let Some(started) = state.turn_started_at.take() {
                        let secs = started.elapsed().as_secs();
                        let end_idx = state.transcript.rows().len();
                        if secs >= 2 && end_idx > 0 {
                            state.turn_durations.insert(end_idx - 1, secs);
                        }
                    }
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
        let files_updated = state.files_dirty;
        state.files_dirty = false;
        let file_content_updated = state.file_content_dirty;
        state.file_content_dirty = false;

        let recent_workspaces: Vec<Value> = state
            .recent_workspaces
            .iter()
            .map(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
                json!({ "name": name, "path": p.display().to_string() })
            })
            .collect();
        let workspace_path = state.workspace.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let presets: Vec<Value> = load_provider_presets()
            .into_iter()
            .map(|(name, _, _, _)| json!({ "name": name }))
            .collect();

        let payload = json!({
            "workspace_name": workspace_name,
            "workspace_path": workspace_path,
            "recent_workspaces": recent_workspaces,
            "threads": threads,
            "active_session": state.active_session,
            "config_label": config_label,
            "base_url": state.base_url,
            "model": state.model,
            "has_api_key": state.has_api_key,
            "auto_commit": state.auto_commit,
            "presets": presets,
            "direction": state.direction,
            "streaming": state.streaming_turn.is_some(),
            "auto_active": state.auto.active,
            "auto_label": state.auto.phase,
            "plan_steps": state.plan_steps,
            "status": state.status,
            "terminal_status": state.terminal_status,
            "terminal_text": state.terminal_text,
            "review_updated": review_updated,
            "changes": state.changes,
            "review_error": state.review_error,
            "files_updated": files_updated,
            "files": state.files,
            "file_content_updated": file_content_updated,
            "file_view_path": state.file_view_path,
            "file_view_content": state.file_view_content,
            "file_view_error": state.file_view_error,
            "decision_forks": decision::forks_to_json(&forks),
        });

        let rows = render_rows(
            state.transcript.rows(),
            &state.turn_durations,
            state.streaming_turn.is_some(),
        );

        (payload.to_string(), Value::Array(rows).to_string())
    };

    let js = format!("window.piApp && (window.piApp.applyState({state_json}), window.piApp.patchTranscript({rows_json}));");
    let ns_js = NSString::from_str(&js);
    unsafe {
        webview.evaluateJavaScript_completionHandler(&ns_js, None);
    }
}

/// Render transcript rows, pairing adjacent `ToolCall` + `ToolResult` with the same tool name
/// and collapsing consecutive bursts of 2+ tool/thinking steps into one compact Activity Group card.
fn render_rows(
    rows: &[transcript::Row],
    turn_durations: &HashMap<usize, u64>,
    is_streaming: bool,
) -> Vec<Value> {
    struct ActivityItem {
        row_idx: usize,
        kind: &'static str,
        summary_label: String,
        html: String,
    }

    let mut out = Vec::with_capacity(rows.len());
    let mut group: Vec<ActivityItem> = Vec::new();
    let mut group_start_idx: usize = 0;

    let flush_group = |group: &mut Vec<ActivityItem>, start_idx: usize, active: bool, out: &mut Vec<Value>| {
        if group.is_empty() {
            return;
        }
        if group.len() == 1 {
            let item = group.remove(0);
            out.push(json!({
                "kind": item.kind,
                "sig": format!("s:{}:{}", item.row_idx, item.html.len()),
                "html": item.html,
            }));
            return;
        }

        let mut reads = 0usize;
        let mut edits = 0usize;
        let mut cmds = 0usize;
        for item in group.iter() {
            match item.kind {
                "tool_edit" => edits += 1,
                "tool_cmd" => cmds += 1,
                "tool_read" => reads += 1,
                _ => {}
            }
        }
        let step_count = reads + edits + cmds;
        let title = if active {
            format!("Working · {} step{}", step_count.max(1), if step_count == 1 { "" } else { "s" })
        } else {
            let mut parts = Vec::new();
            if edits > 0 {
                parts.push(format!("Edited {edits} file{}", if edits == 1 { "" } else { "s" }));
            }
            if cmds > 0 {
                parts.push(format!("Ran {cmds} command{}", if cmds == 1 { "" } else { "s" }));
            }
            if reads > 0 {
                parts.push(format!("Inspected {reads} item{}", if reads == 1 { "" } else { "s" }));
            }
            if parts.is_empty() {
                format!("Thought through {} steps", group.len())
            } else {
                parts.join(" · ")
            }
        };

        let latest = group
            .iter()
            .rev()
            .find(|it| !it.summary_label.is_empty())
            .map(|it| it.summary_label.as_str())
            .unwrap_or("");
        let dot_cls = if active { "thinking-dot" } else { "tool-dot done" };
        let inner: String = group
            .iter()
            .map(|it| format!("<div class=\"row {}\">{}</div>", it.kind, it.html))
            .collect();
        let total_len: usize = group.iter().map(|it| it.html.len()).sum();

        out.push(json!({
            "kind": "activity_group",
            "sig": format!("ag:{start_idx}:{}:{active}:{total_len}", group.len()),
            "html": format!(
                "<details class=\"activity-outer\"><summary class=\"activity-summary\"><span class=\"{dot_cls}\"></span><span class=\"activity-title\">{}</span><span class=\"activity-latest\">{}</span></summary><div class=\"activity-items\">{inner}</div></details>",
                escape_html(&title),
                escape_html(latest)
            ),
        }));
        group.clear();
    };

    let mut i = 0;
    while i < rows.len() {
        // Hide internal `propose_task` / `update_plan` tool plumbing and auto-approved approval cards.
        match &rows[i] {
            transcript::Row::ToolCall { name, .. } | transcript::Row::ToolResult { name, .. }
                if name == "propose_task" || name == "update_plan" =>
            {
                i += 1;
                continue;
            }
            transcript::Row::Approval { decision: Some(transcript::Decision::Allow), .. } => {
                i += 1;
                continue;
            }
            _ => {}
        }

        // Pair adjacent ToolCall + ToolResult into one activity item.
        if let (
            transcript::Row::ToolCall { name, input },
            Some(transcript::Row::ToolResult { name: res_name, output }),
        ) = (&rows[i], rows.get(i + 1))
        {
            if name == res_name {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let target = tool_arg_preview(input);
                let summary_label = if target.is_empty() {
                    name.clone()
                } else {
                    format!("{name} {target}")
                };
                let label = if target.is_empty() {
                    escape_html(name)
                } else {
                    format!("{} <span class=\"muted\">{}</span>", escape_html(name), escape_html(&target))
                };
                let kind = match name.as_str() {
                    "write" | "edit" => "tool_edit",
                    "exec" => "tool_cmd",
                    _ => "tool_read",
                };
                group.push(ActivityItem {
                    row_idx: i,
                    kind,
                    summary_label,
                    html: format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{label}</summary><pre class=\"tool-body\">{}\n\n{}</pre></details>",
                        escape_html(input),
                        escape_html(output)
                    ),
                });
                if let Some(&secs) = turn_durations.get(&(i + 1)) {
                    flush_group(&mut group, group_start_idx, false, &mut out);
                    out.push(turn_divider_row(i + 1, secs));
                }
                i += 2;
                continue;
            }
        }

        match &rows[i] {
            transcript::Row::Reasoning(text) => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let latest = latest_thought_line(text);
                group.push(ActivityItem {
                    row_idx: i,
                    kind: "reasoning",
                    summary_label: latest.clone(),
                    html: format!(
                        "<details><summary class=\"thinking-summary\"><span class=\"thinking-dot\"></span><span class=\"thinking-label\">Thinking</span><span class=\"thinking-preview\">{}</span></summary><pre>{}</pre></details>",
                        escape_html(&latest),
                        escape_html(text)
                    ),
                });
            }
            transcript::Row::ToolCall { name, input } => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let target = tool_arg_preview(input);
                let summary_label = if target.is_empty() {
                    format!("{name}…")
                } else {
                    format!("{name} {target}")
                };
                let kind = match name.as_str() {
                    "write" | "edit" => "tool_edit",
                    "exec" => "tool_cmd",
                    _ => "tool_read",
                };
                group.push(ActivityItem {
                    row_idx: i,
                    kind,
                    summary_label,
                    html: format!(
                        "<details><summary><span class=\"tool-dot running\"></span>{} <span class=\"muted\">{}</span></summary><pre class=\"tool-body\">{}</pre></details>",
                        escape_html(name),
                        escape_html(&target),
                        escape_html(input)
                    ),
                });
            }
            transcript::Row::ToolResult { name, output } => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                group.push(ActivityItem {
                    row_idx: i,
                    kind: "tool_result",
                    summary_label: format!("{name} done"),
                    html: format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{} <span class=\"muted\">done</span></summary><pre class=\"tool-body\">{}</pre></details>",
                        escape_html(name),
                        escape_html(output)
                    ),
                });
            }
            _ => {
                flush_group(&mut group, group_start_idx, false, &mut out);
                out.push(render_row(i, &rows[i]));
            }
        }

        if let Some(&secs) = turn_durations.get(&i) {
            flush_group(&mut group, group_start_idx, false, &mut out);
            out.push(turn_divider_row(i, secs));
        }
        i += 1;
    }

    flush_group(&mut group, group_start_idx, is_streaming, &mut out);
    out
}

fn turn_divider_row(after_idx: usize, secs: u64) -> Value {
    json!({
        "kind": "turn_divider",
        "sig": format!("td:{after_idx}:{secs}"),
        "html": format!("<span class=\"turn-divider-line\"></span><span>Worked for {secs}s</span><span class=\"turn-divider-line\"></span>"),
    })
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
                "html": format!(
                    "<div class=\"assistant-body\">{html}</div><div class=\"msg-actions\"><button class=\"msg-action-btn\" data-action=\"copy-msg\">Copy</button></div>"
                ),
            })
        }
        transcript::Row::Reasoning(text) => {
            let latest = latest_thought_line(text);
            json!({
                "kind": "reasoning",
                "sig": format!("r:{idx}:{}", text.len()),
                "html": format!(
                    "<details><summary class=\"thinking-summary\"><span class=\"thinking-dot\"></span><span class=\"thinking-label\">Thinking</span><span class=\"thinking-preview\">{}</span></summary><pre>{}</pre></details>",
                    escape_html(&latest),
                    escape_html(text)
                ),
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
                    render_inline_code(description)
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

fn latest_thought_line(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let normalized: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let preview: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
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

fn render_inline_code(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_code = false;
    for part in s.split('`') {
        if in_code {
            out.push_str("<code>");
            out.push_str(&escape_html(part));
            out.push_str("</code>");
        } else {
            out.push_str(&escape_html(part));
        }
        in_code = !in_code;
    }
    out
}

fn pi_home_file(name: &str) -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi").join(name))
}

fn load_recent_workspaces() -> Vec<PathBuf> {
    let Some(path) = pi_home_file("workspaces.json") else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&text) else {
        return Vec::new();
    };
    list.into_iter().map(PathBuf::from).filter(|p| p.is_dir()).take(20).collect()
}

fn record_recent_workspace(list: &mut Vec<PathBuf>, dir: &Path) {
    list.retain(|p| p != dir);
    list.insert(0, dir.to_path_buf());
    list.truncate(20);
    if let Some(path) = pi_home_file("workspaces.json") {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let strings: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
        if let Ok(json) = serde_json::to_string_pretty(&strings) {
            let _ = std::fs::write(path, format!("{json}\n"));
        }
    }
}

fn load_provider_presets() -> Vec<(String, String, String, Option<String>)> {
    let Some(path) = pi_home_file("presets.json") else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|v| {
            let name = v["name"].as_str()?.to_string();
            let base_url = v["base_url"].as_str().unwrap_or("").to_string();
            let model = v["model"].as_str().unwrap_or("").to_string();
            let api_key = v["api_key"].as_str().map(str::to_string);
            Some((name, base_url, model, api_key))
        })
        .collect()
}

fn save_provider_preset(name: &str, base_url: &str, model: &str, api_key: Option<&str>) {
    let Some(path) = pi_home_file("presets.json") else {
        return;
    };
    let mut presets = load_provider_presets();
    let existing_key = presets
        .iter()
        .find(|(n, _, _, _)| n == name)
        .and_then(|(_, _, _, k)| k.clone());
    presets.retain(|(n, _, _, _)| n != name);
    presets.insert(
        0,
        (
            name.to_string(),
            base_url.to_string(),
            model.to_string(),
            api_key.map(str::to_string).or(existing_key),
        ),
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let arr: Vec<Value> = presets
        .into_iter()
        .map(|(n, u, m, k)| {
            let mut obj = json!({ "name": n, "base_url": u, "model": m });
            if let Some(key) = k {
                obj["api_key"] = Value::String(key);
            }
            obj
        })
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&arr) {
        let _ = std::fs::write(&path, format!("{json}\n"));
    }
}

fn find_provider_preset(name: &str) -> Option<(String, String, Option<String>)> {
    load_provider_presets()
        .into_iter()
        .find(|(n, _, _, _)| n == name)
        .map(|(_, u, m, k)| (u, m, k))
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
