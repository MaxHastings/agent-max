//! Thin native macOS AppKit shell hosting a single full-window `WKWebView`.
//!
//! All UI lives in embedded HTML/CSS/vanilla JS (`src/ui/{index.html,styles.css,app.js}`),
//! row rendering lives in `gui::render`, and workspace/preset persistence + instant lazy
//! file browsing live in `gui::persistence`.

#![recursion_limit = "256"]

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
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
mod notifications;
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
    WKWebViewConfiguration,
};
use serde_json::{json, Value};

use gui::{agent, auto, build, decision, maintain, persistence, render, session, transcript};
use protocol::milestones::MilestonePlan;
use protocol::{Event, PlanStep, WorktreeChange};

const DRAIN_INTERVAL: f64 = 0.05;


const INDEX_HTML: &str = include_str!("ui/index.html");
const STYLES_CSS: &str = include_str!("ui/styles.css");
const APP_JS: &str = include_str!("ui/app.js");

fn main() {
    let mtm = MainThreadMarker::new().expect("the GUI must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);

    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable AppKit constant.
    let appearance = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) }
        .expect("AppKit dark appearance must be available");
    app.setAppearance(Some(&appearance));

    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}

use workflow::{AutoState, advance_auto_loop, advance_card};
mod workflow;
mod desk_lifecycle;
mod self_update;
mod paint_mailbox;
use paint_mailbox::PaintMailbox;

#[derive(Debug,PartialEq,Eq)]
enum SessionNavigation { New, Open(String) }

#[derive(Debug)]
struct WorkspaceRuntime {
    workspace: Option<PathBuf>,
    active_session: Option<String>,
    transcript: transcript::Transcript,
    agent: Option<agent::Agent>,
    updates: Option<Receiver<agent::Update>>,
    streaming_turn: Option<u64>,
    new_thread_pending: bool,
    deferred_navigation: Option<SessionNavigation>,
    dispatch_pending: bool,
    stop_requested: bool,
    proactive: Option<desk_lifecycle::ProactiveRun>,
    desk_draft: bool,
    pending_desk_action: Option<desk_lifecycle::ForegroundRequest>,
    foreground_invocation:Option<String>,
    outcome_ready: bool,
    turn_started_at: Option<Instant>,
    turn_durations: HashMap<usize, u64>,
    notice: Option<&'static str>,
    web_loaded: bool,
    config_received:bool,
    session_ack:Option<String>,
    update_drafts_restored:bool,
    base_url: String,
    model: String,
    has_api_key: bool,
    direction_editor_snapshot: Option<protocol::direction::Snapshot>,
    direction_save_result: Option<String>,
    pending: Option<protocol::recovery::Pending>,
    pending_session: Option<String>,
    usage: Option<Value>,
    auto_commit: bool,
    verify_command: String,
    director_preset: String,
    direction: String,
    status: Option<String>,
    terminal_status: String,
    terminal_text: String,
    changes: Vec<WorktreeChange>,
    review_error: Option<String>,
    review_dirty: bool,
    dir_reset: bool,
    dir_updated: bool,
    dir_path: String,
    dir_items: Vec<persistence::DirEntryItem>,
    search: Option<Receiver<Vec<String>>>,
    file_view_path: Option<String>,
    file_view_content: Option<String>,
    file_view_error: Option<String>,
    file_content_dirty: bool,
    recent_workspaces: Vec<PathBuf>,
    auto: AutoState,
    plan_steps: Vec<PlanStep>,
    live_activity: Option<String>,
    dismissed_decision_row: Option<usize>,
}

impl Default for WorkspaceRuntime {
    fn default() -> Self {
        Self {
            workspace: None,
            active_session: None,
            transcript: transcript::Transcript::default(),
            agent: None,
            updates: None,
            streaming_turn: None,
            new_thread_pending: false,
            deferred_navigation: None,
            dispatch_pending: false,
            stop_requested: false,
            proactive: None,
            desk_draft: false,
            pending_desk_action: None,
            foreground_invocation:None,
            outcome_ready:false,
            turn_started_at: None,
            turn_durations: HashMap::new(),
            notice: None,
            web_loaded: false,
            config_received:false,
            session_ack:None,
            update_drafts_restored:false,
            base_url: String::new(),
            model: String::new(),
            has_api_key: false,
            direction_editor_snapshot: None,
            direction_save_result: None,
            pending: None,
            pending_session: None,
            usage: None,
            auto_commit: true,
            verify_command: String::new(),
            director_preset: String::new(),
            direction: String::new(),
            status: None,
            terminal_status: "idle".to_string(),
            terminal_text: String::new(),
            changes: Vec::new(),
            review_error: None,
            review_dirty: false,
            dir_reset: false,
            dir_updated: false,
            dir_path: String::new(),
            dir_items: Vec::new(),
            search: None,
            file_view_path: None,
            file_view_content: None,
            file_view_error: None,
            file_content_dirty: false,
            recent_workspaces: Vec::new(),
            auto: AutoState::default(),
            plan_steps: Vec::new(),
            live_activity: None,
            dismissed_decision_row: None,
        }
    }
}

#[derive(Default)]
struct SidebarLayout {
    width: u32,
    collapsed: bool,
    revision: u64,
}

#[derive(Default)]
struct DelegateIvars {
    sidebar: RefCell<SidebarLayout>,
    state: RefCell<WorkspaceRuntime>,
    background: RefCell<HashMap<PathBuf, WorkspaceRuntime>>,
    window: OnceCell<Retained<NSWindow>>,
    webview: OnceCell<Retained<WKWebView>>,
    drain_timer: OnceCell<Retained<NSTimer>>,
    evidence: RefCell<EvidencePoll>,
    desk_control: RefCell<desk_lifecycle::Control>,
    self_update:RefCell<self_update::Control>,
    paint_mailbox: Rc<RefCell<PaintMailbox>>,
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
            let home=std::env::var_os("HOME").and_then(|p|PathBuf::from(p).canonicalize().ok());
            let explicit=std::env::current_dir().ok().and_then(|p|p.canonicalize().ok())
                .filter(|p|p!=Path::new("/")&&Some(p)!=home.as_ref());
            let root=self_update::startup_workspace(self).or(explicit).or_else(||persistence::prepare_initial_desk().ok());
            let root=root.and_then(|path|protocol::desk::workspace_identity(&path).ok());
            {
                let mut state = self.ivars().state.borrow_mut();
                state.recent_workspaces = persistence::load_recent_workspaces();
                if let Some(ref dir) = root {
                    persistence::record_recent_workspace(&mut state.recent_workspaces, dir);
                    state.active_session = self_update::selected_session(self,dir).or_else(||session::latest_session(dir));
                    if let Some(id)=state.active_session.clone(){session::replay_session(dir,&id,&mut state.transcript);}
                    else{session::replay_latest(dir,&mut state.transcript);}
                    state.dir_items = persistence::list_dir_entries(dir, "");
                    state.dir_updated = true;
                }
                state.workspace = root;
            }
            build_window(self);
            start_agent(self);
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            let active = self.ivars().state.borrow();
            let background = self.ivars().background.borrow();
            for runtime in std::iter::once(&*active).chain(background.values()) {
                if let Some(handle) = &runtime.agent {
                    if let Some(id) = runtime.streaming_turn { handle.cancel(id); }
                    handle.shutdown();
                }
            }
        }
    }

    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            notifications::clear(self.mtm());
            evaluate(self, "window.piApp?.refreshWorkspace()");
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    unsafe impl WKNavigationDelegate for AppDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_navigation_policy(
            &self,
            _view: &WKWebView,
            _action: &WKNavigationAction,
            decision_handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // The embedded document is the only navigation the workbench owns.
            // Once it has loaded, a reload or link navigation must not replace
            // the live WKWebView with a blank or external document.
            let policy = if self.ivars().state.borrow().web_loaded {
                WKNavigationActionPolicy::Cancel
            } else {
                WKNavigationActionPolicy::Allow
            };
            decision_handler.call((policy,));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish_navigation(&self, _view: &WKWebView, _nav: Option<&WKNavigation>) {
            self.ivars().state.borrow_mut().web_loaded = true;
            evaluate(self, &format!("window.piApp.loadDraftText({})", json!(persistence::load_composer_drafts())));
            paint(self);
            if std::env::var_os("AGENT_MAX_SMOKE").is_some() {
                if std::env::var_os("AGENT_MAX_SMOKE_SCREENSHOT_DIR").is_some(){evaluate(self,"window.captureScreenshots=true;");}
                if std::env::var("AGENT_MAX_SMOKE").as_deref() == Ok("manual") {
                    evaluate(self, "window.manualImages = true;");
                }
                match std::env::var("AGENT_MAX_SMOKE").as_deref(){
                    Ok("sidebar-persistence")=>{
                        if let Ok(expected)=std::env::var("AGENT_MAX_SIDEBAR_EXPECTED") {
                            evaluate(self,&format!("window.sidebarPersistenceExpected={};{}",json!(expected),include_str!("ui/smoke-sidebar.js")));
                        } else { evaluate(self,"window.webkit.messageHandlers.pi.postMessage(JSON.stringify({kind:'smoke_result',error:'missing sidebar persistence fixture'}));"); }
                    },
                    Ok("interface-native")=>{if std::env::var_os("AGENT_MAX_INTERFACE_RESUME").is_some(){evaluate(self,"window.interfaceResume=true;");}evaluate(self,include_str!("ui/smoke-interface-native.js"));},
                    Ok("first-launch")=>evaluate(self,include_str!("ui/smoke-first-launch.js")),
                    Ok("desk-core")=>{if std::env::var_os("AGENT_MAX_CORE_RESUME").is_some(){evaluate(self,"window.coreResume=true;");}
                        if std::env::var_os("AGENT_MAX_CORE_LIVE").is_some(){evaluate(self,"window.coreLive=true;");}
                        if std::env::var_os("AGENT_MAX_CORE_NOVICE").is_some(){evaluate(self,"window.coreNovice=true;");}
                        if let Ok(phase)=std::env::var("AGENT_MAX_CORE_LEGACY_PHASE"){evaluate(self,&format!("window.coreLegacy={};",json!(phase)));}
                        if let Ok(sequence)=std::env::var("AGENT_MAX_QA_SEQUENCE"){if let Ok(value)=serde_json::from_str::<Value>(&sequence){evaluate(self,&format!("window.coreSequence={};",value));}}
                        if std::env::var_os("AGENT_MAX_QA_FEED").is_some()&&std::env::var_os("AGENT_MAX_QA_BACKGROUND").is_some(){evaluate(self,"window.coreFeed=true;");}
                        evaluate(self,include_str!("ui/smoke-desk-core.js"));},
                    Ok("first-session")=>{if std::env::var_os("AGENT_MAX_STATUS_ONLY").is_some(){evaluate(self,"window.statusOnly=true;");}evaluate(self,include_str!("ui/smoke-first-session.js"));},
                    Ok("desk-multitask")=>{if std::env::var_os("AGENT_MAX_MULTITASK_RESUME").is_some(){evaluate(self,"window.multitaskResume=true;");}evaluate(self,include_str!("ui/smoke-desk-multitask.js"));},
                    Ok("queued-direction")=>evaluate(self,include_str!("ui/smoke-queued-direction.js")),
                    Ok("create-workspace")=>{if std::env::var("AGENT_MAX_CREATE_RESUME").as_deref()==Ok("yes"){evaluate(self,"window.createResume=true;");}evaluate(self,include_str!("ui/smoke-create.js"));},
                    Ok("dogfood")=>{if std::env::var("AGENT_MAX_DOGFOOD_PHASE").as_deref()==Ok("resume"){evaluate(self,"window.dogfoodResume=true");}evaluate(self,include_str!("ui/smoke-dogfood.js"));},
                    _=>evaluate(self,include_str!("ui/smoke.js")),
                }
            }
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
            let json_str = body
                .downcast::<NSString>()
                .map(|s| s.to_string())
                .unwrap_or_default();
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
        let (width, collapsed) = persistence::load_sidebar_layout();
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            sidebar: RefCell::new(SidebarLayout { width, collapsed, revision: 0 }),
            ..Default::default()
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn shell_document() -> String {
    use base64::Engine as _;
    let avatar=base64::engine::general_purpose::STANDARD.encode(include_bytes!("../../../assets/desk-avatar.png"));
    INDEX_HTML
        .replace("/*__DESK_AVATAR__*/",&avatar)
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
    let qa_background=std::env::var_os("AGENT_MAX_SMOKE").is_some() && std::env::var_os("AGENT_MAX_QA_BACKGROUND").is_some();
    window.setTitle(if qa_background{ns_string!("Agent Max Isolated QA")}else{ns_string!("Agent Max")});
    window.setMinSize(NSSize::new(820.0, 560.0));
    window.setDelegate(Some(ProtocolObject::from_ref(delegate)));

    let content = window.contentView().expect("window must have a contentView");
    let bounds = content.bounds();

    let controller = unsafe { WKUserContentController::new(mtm) };
    let handler = ProtocolObject::from_ref(delegate);
    unsafe { controller.addScriptMessageHandler_name(handler, ns_string!("pi")) };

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
    if !qa_background{window.makeKeyAndOrderFront(None);}

    let _ = ivars.window.set(window);
    let _ = ivars.webview.set(webview);

    let app = NSApplication::sharedApplication(mtm);
    setup_main_menu(mtm, &app);
    if qa_background {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    } else {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

fn setup_main_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let main_menu = NSMenu::new(mtm);

    let app_menu_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Agent Max"));
    let quit_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Quit Agent Max"),
            Some(sel!(terminate:)),
            ns_string!("q"),
        )
    };
    app_menu.addItem(&quit_item);
    app_menu_item.setSubmenu(Some(&app_menu));
    main_menu.addItem(&app_menu_item);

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

fn start_runtime(state: &mut WorkspaceRuntime) {
    let workspace = state.workspace.clone();
    let (tx, rx) = channel::<agent::Update>();

    let started = agent::resolve_binary()
        .ok_or_else(|| agent::MISSING_BINARY.to_string())
        .and_then(|bin| match workspace.as_deref() {
            Some(root) => agent::start_in(&bin, root, tx),
            None => agent::start(&bin, tx),
        });

    {
        match started {
            Ok(handle) => {
                handle.get_preferences();
                if !workspace.as_deref().is_some_and(protocol::desk::is_desk) { handle.list_changes(); }
                if let Some(root)=workspace.as_deref().filter(|p|protocol::desk::is_desk(p)){
                    if let Some(id)=state.active_session.as_deref(){
                        if session::latest_session(root).as_deref()!=Some(id){handle.open_session(id);}
                    }
                }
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

}

fn start_agent(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    start_runtime(&mut ivars.state.borrow_mut());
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
    paint(delegate);
}

fn switch_workspace(delegate: &AppDelegate, new_root: PathBuf) {
    let new_root = protocol::desk::workspace_identity(&new_root).unwrap_or(new_root);
    let ivars = delegate.ivars();
    {
        let mut active = ivars.state.borrow_mut();
        if active.workspace.as_ref() == Some(&new_root) { return; }
        let mut background = ivars.background.borrow_mut();
        let mut next = background.remove(&new_root).unwrap_or_else(|| {
            let mut transcript = transcript::Transcript::default();
            session::replay_latest(&new_root, &mut transcript);
            WorkspaceRuntime {
                workspace: Some(new_root.clone()),
                active_session: session::latest_session(&new_root),
                transcript,
                ..Default::default()
            }
        });
        notifications::clear(delegate.mtm());
        next.notice = None;
        next.web_loaded = active.web_loaded;
        next.recent_workspaces = std::mem::take(&mut active.recent_workspaces);
        persistence::record_recent_workspace(&mut next.recent_workspaces, &new_root);
        next.dir_reset = true;
        next.dir_path.clear();
        next.dir_items = persistence::list_dir_entries(&new_root, "");
        next.dir_updated = true;
        next.file_content_dirty = true;
        next.review_dirty = true;
        let old = std::mem::replace(&mut *active, next);
        if let Some(root) = old.workspace.clone() {
            background.insert(root, old);
        }
    }
    let existing = ivars.state.borrow().agent.clone();
    if let Some(handle) = existing {
        if !protocol::desk::is_desk(&new_root) { handle.list_changes(); }
        paint(delegate);
    } else {
        start_agent(delegate);
    }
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

fn evaluate(delegate: &AppDelegate, script: &str) {
    if let Some(view) = delegate.ivars().webview.get() {
        unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(script), None) };
    }
}

fn attach_images(delegate: &AppDelegate) {
    use base64::Engine;
    let paths = if std::env::var("AGENT_MAX_SMOKE").as_deref() == Ok("auto") {
        vec![PathBuf::from("sample.png")]
    } else {
        let panel = NSOpenPanel::openPanel(delegate.mtm());
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(true);
        let types = ["png", "jpeg", "jpg", "gif", "webp"].map(NSString::from_str);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&objc2_foundation::NSArray::from_retained_slice(&types)));
        if panel.runModal() != NSModalResponseOK { return; }
        panel.URLs().iter().filter_map(|url| url.path().map(|p| PathBuf::from(p.to_string()))).collect()
    };
    let mut images = Vec::new();
    for path in paths {
        let mime = match path.extension().and_then(|v| v.to_str()).unwrap_or("").to_lowercase().as_str() {
            "jpeg" | "jpg" => "jpeg",
            "png" => "png",
            "gif" => "gif",
            "webp" => "webp",
            _ => continue,
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                images.push(format!("data:image/{mime};base64,{data}"));
            }
            Err(err) => delegate.ivars().state.borrow_mut().status = Some(err.to_string()),
        }
    }
    evaluate(delegate, &format!("window.piApp.attachImages({})", json!(images)));
}

fn handle_ui_message(delegate: &AppDelegate, msg: &Value) {
    let kind = msg["kind"].as_str().unwrap_or("");
    let ivars = delegate.ivars();

    if self_update::blocked(delegate)&&!matches!(kind,"update_drafts_restored"|"draft_status"){return;}
    match kind {
        "install_update"=>self_update::install(delegate,&msg["drafts"]),
        "update_drafts_restored"=>{if self_update::draft_ack(delegate,msg){ivars.state.borrow_mut().update_drafts_restored=true;}},
        "attach_images" => attach_images(delegate),
        "save_composer_drafts" => {
            if let Err(error) = persistence::save_composer_drafts(&msg["entries"]) {
                eprintln!("Could not save composer drafts: {error}");
                evaluate(delegate, "window.piApp.draftSaveFailed()");
            }
            return;
        }
        "dogfood_summary" if matches!(std::env::var("AGENT_MAX_SMOKE").as_deref(),Ok("dogfood"|"first-session"|"desk-multitask")) => {println!("Dogfood summary: {}",msg["summary"]);},
        "smoke_resize" if std::env::var_os("AGENT_MAX_SMOKE").is_some() => {
            if let Some(window)=ivars.window.get(){window.setContentSize(if msg["wide"]==true{NSSize::new(1180.0,780.0)}else{NSSize::new(760.0,620.0)});}
        }
        "smoke_snapshot" if std::env::var_os("AGENT_MAX_SMOKE").is_some() => {
            if let (Some(dir),Some(view),Some(name))=(std::env::var_os("AGENT_MAX_SMOKE_SCREENSHOT_DIR"),ivars.webview.get(),msg["name"].as_str()){
                if ["desk","workspace","review","narrow","files","settings"].contains(&name){
                    let path=PathBuf::from(dir).join(format!("{name}.tiff"));
                    let view_ref=view.clone();let name=name.to_owned();
                    let block=block2::RcBlock::new(move|image:*mut objc2_app_kit::NSImage,_error:*mut objc2_foundation::NSError|{
                        let ok=unsafe{image.as_ref()}.and_then(|i|i.TIFFRepresentation()).is_some_and(|data|
                            data.writeToFile_atomically(&NSString::from_str(&path.to_string_lossy()),true));
                        let js=NSString::from_str(&format!("window.smokeSnapshots[{}]={ok}",json!(name)));
                        unsafe{view_ref.evaluateJavaScript_completionHandler(&js,None);}
                    });
                    unsafe{view.takeSnapshotWithConfiguration_completionHandler(None,&block);}
                }
            }
        }
        "sidebar_persistence_result" if std::env::var_os("AGENT_MAX_SMOKE").is_some() => {
            println!("Smoke sidebar persistence: width={} collapsed={}", msg["width"], msg["collapsed"]);
        }
        "smoke_titles" if std::env::var_os("AGENT_MAX_SMOKE").is_some() => {
            // The Python host owns the smoke fixture assertions. Keep the rendered
            // titles available to it without putting test-only state in the UI.
            if let Some(titles) = msg["titles"].as_array() {
                for title in titles.iter().filter_map(Value::as_str) {
                    println!("Smoke sidebar title: {title}");
                }
            }
        }
        "qa_poll" if std::env::var("AGENT_MAX_SMOKE").as_deref()==Ok("desk-core")&&std::env::var_os("AGENT_MAX_QA_BACKGROUND").is_some()=>{
            if let Some(dir)=std::env::var_os("AGENT_MAX_QA_FEED").map(PathBuf::from){
                let index=msg["index"].as_u64().unwrap_or(0);
                let next=std::fs::read_to_string(dir.join("prompts.json")).ok().and_then(|v|serde_json::from_str::<Value>(&v).ok()).and_then(|v|v.get(index as usize).cloned()).unwrap_or(Value::Null);
                evaluate(delegate,&format!("window.coreNext={};",next));
            }
        }
        "qa_observed" if std::env::var("AGENT_MAX_SMOKE").as_deref()==Ok("desk-core")&&std::env::var_os("AGENT_MAX_QA_BACKGROUND").is_some()=>{
            if let Some(dir)=std::env::var_os("AGENT_MAX_QA_FEED").map(PathBuf::from){
                use std::io::Write;
                if let Ok(mut file)=std::fs::OpenOptions::new().create(true).append(true).open(dir.join("observations.ndjson")){
                    let _=writeln!(file,"{}",json!({"index":msg["index"],"transcript":msg["transcript"],"running":msg["running"]}));
                }
            }
        }
        "smoke_result" if std::env::var_os("AGENT_MAX_SMOKE").is_some() => {
            let error = msg["error"].as_str().unwrap_or("missing result");
            if !error.is_empty() {
                eprintln!("WKWebView smoke failure: {error}");
                std::process::exit(1);
            }
            println!("WKWebView checks completed");
            NSApplication::sharedApplication(delegate.mtm()).terminate(None);
        }
        "open_desk" => {
            let root = {
                let state = ivars.state.borrow();
                persistence::prepare_desk(state.workspace.as_deref(), &state.director_preset, &state.base_url, &state.model)
            };
            match root {
                Ok(root) => switch_workspace(delegate, root),
                Err(error) => { ivars.state.borrow_mut().status = Some(error); paint(delegate); }
            }
            return;
        }
        "trusted_check_decision" => {
            let job=msg["job_id"].as_str().unwrap_or("");
            let outcome=desk_lifecycle::decide_trusted_check(delegate,job,msg["approved"]==true);
            ivars.state.borrow_mut().status=Some(outcome);paint(delegate);return;
        }
        "desk_decision" => {
            let id = msg["proposal_id"].as_str().unwrap_or("");
            let approved=msg["approved"] == true;
            if let Some(outcome)=decide_desk_proposal(delegate,id,approved){
                let mut state=ivars.state.borrow_mut();
                if let Some(agent)=state.agent.clone(){state.dispatch_pending=agent.record_desk_receipt(if approved{"Approved."}else{"Declined."},outcome);}
            }
            paint(delegate);
            return;
        }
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
        "recover" => {
            let mut state=ivars.state.borrow_mut();
            if state.streaming_turn.is_some() || state.dispatch_pending || state.auto.active || state.new_thread_pending {return;}
            let (Some(root),Some(id),Some(task))=(&state.workspace,&state.pending_session,&state.pending) else{return};
            if msg["session"]!=*id || msg["workspace"]!=root.to_string_lossy().as_ref() ||
                protocol::recovery::Pending::load(root,id).as_ref()!=Some(task){return;}
            if msg["resume_exact"]==true {
                if !state.auto_commit{state.status=Some("Automatic commits are disabled. The retained edits stay uncommitted.".into());return;}
                if let (Some(task_id),Some(basis),Some(handle))=(task.task_id.as_deref(),protocol::action_history::DiscoveryBasis::capture(root),state.agent.as_ref()){
                    if task.authority.is_some()&&task.direction.as_ref()==Some(&basis.direction)&&task.ownership.as_ref().is_some_and(|m|m.conflict.is_none()&&!m.owned.is_empty()){let job=format!("local-recovery-{}-{}",std::process::id(),protocol::evidence::timestamp());state.dispatch_pending=handle.resume_verified_task(&job,id,task_id,basis);}
                }
            }else if msg["inspect"]==true {
                if let Some(handle)=&state.agent {
                    state.dispatch_pending=handle.start_discovery(&task.inspection(),true);
                    state.dismissed_decision_row=Some(state.transcript.rows().len());
                }
            } else if let Err(e)=task.clear(root,id) {state.status=Some(e.to_string());}
            else {state.pending=None;state.pending_session=None;}
        }
        "rename_session" => {
            let mut state = ivars.state.borrow_mut();
            if let (Some(root), Some(id), Some(title)) = (state.workspace.as_deref(), msg["session_id"].as_str(), msg["title"].as_str()) {
                if let Err(err) = session::rename_session(root, id, title) {
                    state.status = Some(format!("Rename failed: {err}"));
                }
            }
        }
        "delete_session" => {
            if let Some(sid) = msg["session_id"].as_str() {
                if !sid.is_empty() && !sid.contains('/') && !sid.contains("..") {
                    let mut state = ivars.state.borrow_mut();
                    if let Some(ref root) = state.workspace {
                        if state.streaming_turn.is_some() || state.dispatch_pending || state.new_thread_pending || state.deferred_navigation.is_some() || state.auto.active || !session::list_sessions(root).iter().any(|id|id==sid) { return; }
                        let session_path=protocol::desk::sessions(root).join(sid);
                        // A conversation can contain the only exact retained
                        // ownership checkpoint. Do not delete it as chat history.
                        if !matches!(session_path.join("pending.json").symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound){return;}
                        if protocol::desk::is_desk(root)&&desk_lifecycle::desk_session_deletion_blocked(root,sid){
                            state.status=Some("This thread still owns linked work or a pending decision. Keep it until the work is resolved.".into());
                            return;
                        }
                        if let Err(error)=std::fs::remove_dir_all(session_path){state.status=Some(format!("Couldn't delete thread: {error}"));return;}
                        if state.active_session.as_deref() == Some(sid) {
                            request_session_navigation(&mut state,SessionNavigation::New);
                        }
                    }
                }
            }
        }
        "draft_status" => {let mut state=ivars.state.borrow_mut();if state.workspace.as_deref().is_some_and(protocol::desk::is_desk){state.desk_draft=msg["editing"].as_bool().unwrap_or(false);}return;}
        "send" | "send_with_images" => {
            let prompt = msg["prompt"].as_str().unwrap_or("").trim().to_string();
            let images: Vec<String> = msg["images"].as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if prompt.is_empty() && images.is_empty() { return; }
            let is_desk=ivars.state.borrow().workspace.as_deref().is_some_and(protocol::desk::is_desk);
            let active_work=if is_desk{desk_active_work(delegate)}else{vec![]};
            let prompt=if is_desk{desk_chat_prompt(delegate,&prompt)}else{prompt};
            let mut state = ivars.state.borrow_mut();
            if state.new_thread_pending || state.deferred_navigation.is_some() || state.streaming_turn.is_some() || state.dispatch_pending { return; }
            state.dismissed_decision_row = Some(state.transcript.rows().len());
            if let Some(handle) = state.agent.clone() {
                if state.auto.objective.as_ref().is_some_and(|o|o.stage.active()){workflow::stop_objective(&mut state,protocol::action_history::ObjectiveStage::Paused,"Paused for your direct workspace message.");}
                state.auto.active=false;
                state.dispatch_pending=if is_desk {
                    let id=format!("{}-{}",std::process::id(),protocol::evidence::timestamp());
                    state.foreground_invocation=Some(id.clone());
                    handle.start_desk_turn(&prompt,active_work,id,images)
                } else if images.is_empty(){handle.start_turn(&prompt)}
                else {handle.start_turn_with_images(&prompt,images)};
                if is_desk&&state.dispatch_pending{state.live_activity=Some("Reading your message…".into());}
            } else {
                state.status = Some("agent-core is not running".to_string());
            }
        }
        "cancel" | "pause_auto" => {
            let mut state = ivars.state.borrow_mut();
            let outcome = desk_lifecycle::request_stop(&mut state);
            state.status = Some(outcome);
        }
        "build" => { begin_discovery(&mut ivars.state.borrow_mut(), true, None); }
        "maintain" => { begin_discovery(&mut ivars.state.borrow_mut(), false, None); }
        "auto" => { begin_auto(&mut ivars.state.borrow_mut()); }
        "new_session" => {
            request_session_navigation(&mut ivars.state.borrow_mut(),SessionNavigation::New);
        }
        "open_session" => {
            if let Some(sid) = msg["session_id"].as_str() {
                request_session_navigation(&mut ivars.state.borrow_mut(),SessionNavigation::Open(sid.into()));
            }
        }
        "open_direction" => {
            // Re-read on every drawer opening, including after a milestone advance
            // or an external edit that did not produce an agent event.
            {let mut state=ivars.state.borrow_mut();state.direction_editor_snapshot=state.workspace.as_deref().and_then(|r|protocol::direction::snapshot(r).ok());state.direction_save_result=None;}
            paint(delegate);
        }
        "save_direction" => {
            let text = msg["text"].as_str().unwrap_or("").to_string();
            let mut state=ivars.state.borrow_mut();
            let expected=state.direction_editor_snapshot.clone();
            save_direction_expected(&mut state,text,expected);

        }
        "desk_policy" => { desk_lifecycle::save_policy(delegate, msg); }
        "save_settings" => {
            let base_url = msg["base_url"].as_str().unwrap_or("").to_string();
            let model = msg["model"].as_str().unwrap_or("").to_string();
            let api_key = msg["api_key"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let auto_commit = msg["auto_commit"].as_bool();
            let mut state = ivars.state.borrow_mut();
            if let Some(ac) = auto_commit {
                state.auto_commit = ac;
            }
            if let Some(handle) = state.agent.clone() {
                handle.set_settings(&base_url, &model);
                handle.update_preferences(api_key, auto_commit, msg["verify_command"].as_str().map(String::from),
                    msg["director_preset"].as_str().map(String::from));
                state.status = Some("Settings saved.".to_string());
            }
        }
        "save_sidebar_layout" => {
            let width = msg["width"].as_u64().unwrap_or(u64::from(persistence::DEFAULT_SIDEBAR_WIDTH));
            let width = width.clamp(
                u64::from(persistence::MIN_SIDEBAR_WIDTH),
                u64::from(persistence::MAX_SIDEBAR_WIDTH),
            ) as u32;
            let collapsed = msg["collapsed"].as_bool().unwrap_or(false);
            let revision = msg["revision"].as_u64().unwrap_or(0);
            let mut sidebar = ivars.sidebar.borrow_mut();
            if revision > sidebar.revision {
                match persistence::save_sidebar_layout(width, collapsed) {
                    Ok(()) => *sidebar = SidebarLayout { width, collapsed, revision },
                    Err(error) => {
                        eprintln!("Could not persist sidebar layout: {error}");
                        ivars.state.borrow_mut().status = Some("Could not save sidebar layout.".into());
                    }
                }
            }
        }
        "save_preset" => {
            let name = msg["name"].as_str().unwrap_or("").trim().to_string();
            let base_url = msg["base_url"].as_str().unwrap_or("").trim().to_string();
            let model = msg["model"].as_str().unwrap_or("").trim().to_string();
            let api_key = msg["api_key"].as_str().map(str::trim).filter(|s| !s.is_empty());
            if !name.is_empty() {
                persistence::save_provider_preset(&name, &base_url, &model, api_key);
                ivars.state.borrow_mut().status = Some(format!("Saved preset: {name}"));
            }
        }
        "apply_preset" => {
            if let Some(name) = msg["name"].as_str() {
                if let Some((base_url, model, api_key)) = persistence::find_provider_preset(name) {
                    let mut state = ivars.state.borrow_mut();
                    if let Some(handle) = state.agent.clone() {
                        handle.set_settings(&base_url, &model);
                        handle.update_preferences(Some(api_key.as_deref().unwrap_or("")), None, None, None);
                        state.status = Some(format!("Switched preset: {name}"));
                    }
                }
            }
        }
        "another_suggestion"=>{
            let mut state=ivars.state.borrow_mut();
            begin_discovery(&mut state,true,Some("Review a different concrete next step or roadmap; preserve the agreed Direction."));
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
                Some(transcript::Row::Planning{turn_id,result,decision:None})=>result.proposal_text().map(|(title,description)|(*turn_id,title,description,result.clone())),
                // Older cards remain readable but cannot become a different
                // effect without explicit pinned legacy migration in Desk.
                _=>None
            };
            if let Some((turn_id,title,description,result))=proposal{
                if !accepted{state.transcript.decide_proposal(turn_id,&title,&description,false);return;}
                let Some(root)=state.workspace.clone()else{return;};
                let Some(session)=state.active_session.clone()else{return;};
                if state.streaming_turn.is_some()||state.dispatch_pending{return;}
                let linked=current_local_discovery(&root,&session,turn_id);
                let Some((desk,run))=linked else{state.status=Some("Planning result is stale; run Build again.".into());return;};
                let basis=run.discovery_basis.as_ref();
                let disposition=match (&result,basis){
                    (protocol::planning::Result::Roadmap{draft},Some(basis))=>{
                        let old=basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("");
                        let Some(content)=draft.render().and_then(|section|protocol::milestones::initialize(old,&section))else{state.status=Some("Invalid roadmap; no changes saved.".into());return;};
                        protocol::desk::Proposal::Direction{workspace:run.workspace.clone(),content,summary:"Save agreed roadmap without replacing existing direction".into(),expected:basis.direction.authoritative.clone(),expected_legacy:basis.direction.legacy.clone()}
                    },
                    _=>protocol::desk::Proposal::Dispatch{workspace:run.workspace.clone(),action:protocol::desk::DispatchAction::Task,prompt:Some(description.clone()),expected_direction:None,expected_revision:None}
                };
                let job=format!("local-task-{}-{}",std::process::id(),protocol::evidence::timestamp());
                if !record_local_continuation(&desk,&run,&job,disposition){state.status=Some("Planning decision already resolved or journal unavailable.".into());return;}
                match result{
                    protocol::planning::Result::Roadmap{draft}=>{
                        let Some(basis)=basis.filter(|b|b.current(&root))else{state.status=Some("Roadmap is stale; run Build again.".into());return;};
                        let section=draft.render().unwrap_or_default();
                        match desk_lifecycle::save_roadmap(&root,basis,&section){
                            Ok(content)=>{finish_local_continuation(&desk,&job,"Agreed roadmap saved.");state.transcript.decide_proposal(turn_id,&title,&description,true);state.direction=content;state.status=Some("Agreed roadmap saved; previous Direction and Verify preserved.".into());if let Some(handle)=&state.agent{handle.list_changes();}},
                            Err(error)=>{finish_local_continuation(&desk,&job,&format!("No roadmap saved: {error}"));state.status=Some(error)}
                        }
                    },
                    protocol::planning::Result::Work{..}=>{
                        if basis.is_none_or(|b|!b.current(&root)){state.status=Some("Work proposal is stale; run Build again.".into());return;}
                        if let Some(handle)=state.agent.clone(){
                            if handle.run_desk_task(&job,protocol::desk::DispatchAction::Task,&title,&description,protocol::desk::TaskAuthority::Reviewed){
                                finish_local_continuation(&desk,&job,"Task dispatched.");state.transcript.decide_proposal(turn_id,&title,&description,true);state.dispatch_pending=true;
                            }else{finish_local_continuation(&desk,&job,"No task dispatched: worker unavailable.");state.status=Some("Worker unavailable; run Build again.".into());}
                        }
                    },
                    _=>{}
                }
            }
        }
        "advance_milestone" => {
            let mut state = ivars.state.borrow_mut();
            let Some(card) = advance_card(&state) else { return };
            if card != msg["card"] { state.status = Some("Roadmap changed. Review again.".into()); }
            else if msg["approved"] == true && card["valid"] == true {
                let root = state.workspace.as_deref().unwrap();
                let job=card["job_id"].as_str().unwrap_or_default();
                let result=current_local_discovery(root,card["session"].as_str().unwrap_or_default(),card["turn"].as_u64().unwrap_or_default()).filter(|(_,r)|r.proposal_id==job).ok_or("Original transition basis unavailable".to_string()).and_then(|(desk,run)|{
                    let basis=run.discovery_basis.as_ref().ok_or("Original transition basis unavailable")?;
                    let old=basis.direction.authoritative.as_deref().ok_or("No canonical Direction")?;
                    let content=protocol::milestones::advance(old).ok_or("No valid transition")?;
                    let proposal=protocol::desk::Proposal::Direction{workspace:run.workspace.clone(),content,summary:"Advance verified milestone".into(),expected:basis.direction.authoritative.clone(),expected_legacy:basis.direction.legacy.clone()};
                    let id=format!("local-advance-{}-{}",std::process::id(),protocol::evidence::timestamp());
                    if !record_local_continuation(&desk,&run,&id,proposal){return Err("Transition already resolved or journal unavailable.".into());}
                    if !desk_lifecycle::verified_transition(root,basis){
                        if state.agent.as_ref().is_some_and(|h|h.run_verification(&id,basis.clone(),true)){
                            finish_local_continuation(&desk,&id,"Verification dispatched; transition is conditional on pass.");return Ok(None);
                        }
                        finish_local_continuation(&desk,&id,"No milestone advanced: worker unavailable.");return Err("Worker unavailable.".into());
                    }
                    let result=desk_lifecycle::save_advance(root,basis);
                    finish_local_continuation(&desk,&id,if result.is_ok(){"Verified milestone advanced."}else{"No milestone advanced."});
                    result.map(Some)
                });
                match result {
                    Ok(None)=>{state.dispatch_pending=true;state.status=Some("Running saved verification; milestone advances only on pass.".into());state.dismissed_decision_row=Some(state.transcript.rows().len());},
                    Ok(Some(content))=>{state.direction=content;state.status=Some("Milestone advanced.".into());state.dismissed_decision_row=Some(state.transcript.rows().len());if let Some(handle)=&state.agent{handle.list_changes();}},
                    Err(error)=>state.status=Some(error)
                }
            } else { state.dismissed_decision_row = Some(state.transcript.rows().len()); }
        }
        "decision_continue" => {
            if advance_card(&ivars.state.borrow()).is_some() {return;}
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
            let mut state = ivars.state.borrow_mut();
            let Some((_,forks))=active_decision(&state)else{return;};
            if forks.len()!=answers.len()||!forks.iter().zip(&answers).all(|(fork,(q,a))|fork.question==*q&&fork.options.iter().any(|o|o.label==*a)){state.status=Some("Choose the displayed product options.".into());return;}
            let answers:Vec<_>=forks.iter().zip(&answers).filter_map(|(fork,(q,a))|fork.options.iter().find(|o|o.label==*a).map(|o|(q.clone(),decision::selected_text(o)))).collect();
            queue_workspace_choice(&mut state,|mode|if mode==protocol::planning::Mode::Roadmap{build::roadmap_followup(&answers)}else{decision::format_decision_reply(&answers)});
        }
        "decision_dig_deeper"=>{
            let question=msg["question"].as_str().unwrap_or("");
            let mut state=ivars.state.borrow_mut();
            if active_decision(&state).is_some_and(|(_,forks)|forks.iter().any(|f|f.question==question)){queue_workspace_choice(&mut state,|_|decision::dig_deeper_prompt(question));}
        }
        "decision_let_pi_decide"=>{
            let mut state=ivars.state.borrow_mut();
            let Some((_,forks))=active_decision(&state)else{return;};
            let questions=forks.into_iter().map(|f|f.question).collect::<Vec<_>>();
            queue_workspace_choice(&mut state,|_|decision::let_pi_decide_prompt(&questions));
        }
        // Instant local Files tab operations (never blocked by an in-flight agent turn!)
        "quick_files" => {
            let mut state = ivars.state.borrow_mut();
            if let Some(root) = state.workspace.clone() {
                let (tx, rx) = channel();
                state.search = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(persistence::quick_files(&root));
                });
            }
        }
        "list_dir" => {
            let rel = msg["path"].as_str().unwrap_or("").to_string();
            let mut state = ivars.state.borrow_mut();
            if let Some(root) = state.workspace.clone() {
                state.dir_items = persistence::list_dir_entries(&root, &rel);
                state.dir_path = rel;
                state.dir_updated = true;
            }
        }
        "read_file" => {
            if let Some(path) = msg["path"].as_str() {
                let mut state = ivars.state.borrow_mut();
                if let Some(root) = state.workspace.clone() {
                    state.file_view_path = Some(path.to_string());
                    match persistence::read_workspace_file(&root, path) {
                        Ok(content) => {
                            state.file_view_content = Some(content);
                            state.file_view_error = None;
                        }
                        Err(err) => {
                            state.file_view_content = None;
                            state.file_view_error = Some(err);
                        }
                    }
                    state.file_content_dirty = true;
                }
            }
        }
        "open_url" => {
            if let Some(url) = msg["url"].as_str() {
                if url.starts_with("https://") || url.starts_with("http://") {
                    let _ = Command::new("open").arg(url).spawn();
                }
            }
        }
        "reveal_desk_file" => {
            let mut state=ivars.state.borrow_mut();
            let path=state.workspace.as_deref().filter(|root|protocol::desk::is_desk(root)).zip(state.active_session.as_deref())
                .and_then(|(root,sid)|desk_lifecycle::recorded_file_for_reveal(root,sid,msg["job_id"].as_str()?,msg["path"].as_str()?,&protocol::desk::known_workspaces()));
            if let Some(path)=path{
                if Command::new("open").arg("-R").arg(path).spawn().is_err(){state.status=Some("Couldn't show the file in Finder.".into());}
            }else{state.status=Some("That recorded file is no longer available.".into());}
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
        "refresh_changes" => {
            if let Some(handle) = &ivars.state.borrow().agent {
                handle.refresh_changes();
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
        "terminal_input" => {
            if let Some(text) = msg["text"].as_str() {
                if let Some(handle) = ivars.state.borrow().agent.clone() {
                    handle.terminal_input(text);
                }
            }
        }
        _ => {}
    }

    paint(delegate);
}

type EvidenceResult = std::io::Result<Vec<protocol::evidence::Observation>>;
#[derive(Default)]
struct EvidencePoll {
    last: Option<Instant>,
    rx: Option<Receiver<EvidenceResult>>,
    latest: Vec<protocol::evidence::Observation>,
    discard_pending:bool,
}
fn poll_evidence(delegate: &AppDelegate) {
    let mut poll = delegate.ivars().evidence.borrow_mut();
    if let Some(rx) = poll.rx.as_ref() {
        match rx.try_recv() {
            Ok(result) => {
                poll.rx = None;
                if poll.discard_pending {poll.discard_pending=false;poll.last=None;}
                else if let Ok(items)=result {poll.latest=items;}
            },
            Err(std::sync::mpsc::TryRecvError::Disconnected) => { poll.rx = None; poll.discard_pending=false; },
            Err(std::sync::mpsc::TryRecvError::Empty) => {},
        }
        return;
    }
    if poll.last.is_some_and(|t| t.elapsed().as_secs() < 30) {return;}
    let Some(root) = protocol::desk::root() else {return;};
    if !root.is_dir() {return;}
    poll.last = Some(Instant::now());
    let paths = protocol::desk::known_workspaces();
    let (tx, rx) = channel();
    poll.rx = Some(rx);
    std::thread::spawn(move || {
        let result = protocol::evidence::observe(&root, &paths)
            .map(|_| protocol::evidence::recent(&root, &paths));
        let _ = tx.send(result);
    });
}
fn drain_updates(delegate: &AppDelegate) {
    poll_evidence(delegate);
    let ivars = delegate.ivars();
    let files = ivars.state.borrow().search.as_ref().and_then(|rx| rx.try_recv().ok());
    if let Some(files) = files {
        ivars.state.borrow_mut().search = None;
        evaluate(delegate, &format!("window.piApp.quickFiles({})", json!(files)));
    }
    let focused = ivars.window.get().is_some_and(|w| w.isKeyWindow())
        && NSApplication::sharedApplication(delegate.mtm()).isActive();
    let mut notices = Vec::new();
    let mut dirty = drain_runtime(&mut ivars.state.borrow_mut(), false, focused, &mut notices);
    for runtime in ivars.background.borrow_mut().values_mut() {
        dirty |= drain_runtime(runtime, true, focused, &mut notices);
    }
    dirty |= desk_lifecycle::apply_foreground_action(delegate);
    dirty |= self_update::tick(delegate);
    if !self_update::blocked(delegate){dirty |= desk_lifecycle::tick(delegate, focused);}
    let ui_pending=ivars.paint_mailbox.borrow().pending();
    if dirty || ui_pending { paint(delegate); }
    for (workspace, notice) in notices {
        notifications::notify(delegate.mtm(), &workspace, notice);
    }
}

/// A worker's session is part of its exact active task identity. Navigation
/// waits for that workflow to finish instead of silently stopping it or
/// switching the worker journal underneath its next step.
fn request_session_navigation(state:&mut WorkspaceRuntime,navigation:SessionNavigation){
    if state.new_thread_pending||state.deferred_navigation.is_some(){return;}
    state.deferred_navigation=Some(navigation);
    if !dispatch_session_navigation(state){
        state.status=Some("Thread will open after this work ends. You can keep working in Desk.".into());
    }
}
fn dispatch_session_navigation(state:&mut WorkspaceRuntime)->bool{
    if state.auto.active||state.streaming_turn.is_some()||state.dispatch_pending||state.new_thread_pending{return false;}
    let Some(navigation)=state.deferred_navigation.take()else{return false;};
    let sent=state.agent.as_ref().is_some_and(|agent|match &navigation{
        SessionNavigation::New=>agent.new_session(),
        SessionNavigation::Open(sid)=>agent.open_session(sid),
    });
    state.new_thread_pending=sent;
    state.dismissed_decision_row=None;
    state.status=Some(if sent{"Opening thread…"}else{"Agent is not running. Reopen this workspace to start a thread."}.into());
    true
}

fn drain_runtime(state: &mut WorkspaceRuntime, background: bool, focused: bool,
                 notices: &mut Vec<(PathBuf, &'static str)>) -> bool {
    let mut dirty = false;
    while let Some(update) = state.updates.as_ref().and_then(|rx| rx.try_recv().ok()) {
        let running = state.streaming_turn.is_some();
        let pending = state.dispatch_pending;
        let completed = matches!(update, agent::Update::Event(Event::TurnCompleted { .. }));
        let failed = matches!(update, agent::Update::Event(Event::TurnFailed { .. }));
        let terminal=match &update {
            agent::Update::Event(Event::TurnCompleted{turn_id}|Event::TurnFailed{turn_id,..}|Event::TurnCancelled{turn_id})=>Some(*turn_id),
            _=>None,
        };
        let worker_exited=matches!(&update,agent::Update::Failed(_)|agent::Update::Exited(_));
        apply_update(state, update);
        if terminal.is_some() || worker_exited {
            state.outcome_ready=true;
            if !state.auto.active && state.auto.desk_id.is_some(){
                if state.auto.objective.as_ref().is_some_and(|o|o.stage.active()&&o.stop_requested){workflow::finish_requested_stop(state);}
                else if state.auto.objective.as_ref().is_some_and(|o|o.stage.active()){let reason=state.status.clone().unwrap_or_else(||"Interrupted; existing work preserved.".into());workflow::stop_objective(state,protocol::action_history::ObjectiveStage::Paused,&reason);}
                desk_lifecycle::finish_auto_outcome(state,terminal);
            }
        }
        if running && (completed || failed) && !state.auto.active && state.proactive.is_none() && (background || !focused) {
            let notice = if failed { "Failed" } else if active_decision(state).is_some() {
                "Decision"
            } else { "Finished" };
            if background { state.notice = Some(notice); }
            if let Some(root) = &state.workspace { notices.push((root.clone(), notice)); }
        }
        dirty |= !background || running != state.streaming_turn.is_some() || pending != state.dispatch_pending;
    }
    dirty|=dispatch_session_navigation(state);
    dirty
}

fn apply_update(state: &mut WorkspaceRuntime, update: agent::Update) {
    let desk=state.workspace.as_deref().is_some_and(protocol::desk::is_desk);
    match update {
        agent::Update::Event(event) => {
            state.transcript.apply(&event);
            let reload=matches!(event,Event::Config{..}|Event::SessionStarted{..}|Event::TurnCompleted{..}|Event::TurnFailed{..}|Event::TurnCancelled{..});
            match event {
                Event::TurnStarted { turn_id, .. } => {
                    state.pending_desk_action=None;if !state.dispatch_pending{state.foreground_invocation=None;}
                    state.notice = None;
                    state.dispatch_pending = false;
                    state.streaming_turn = Some(turn_id);
                    if state.stop_requested && !state.agent.as_ref().is_some_and(|h|h.cancel(turn_id)) {
                        state.stop_requested=false;
                    }
                    state.usage = None;
                    state.turn_started_at = Some(Instant::now());
                    state.status = (state.new_thread_pending||state.deferred_navigation.is_some()).then(||"Thread will open after this work ends.".into());
                    state.plan_steps.clear();
                    state.live_activity = Some(if desk{"Reading your message…"}else{"Working…"}.to_string());
                }
                Event::ToolStreaming { name, bytes, preview, .. } => {
                    if desk{state.live_activity=Some("Checking your request…".into());return;}
                    let verb = match name.as_str() {
                        "write" => "Writing",
                        "edit" => "Editing",
                        "exec" => "Command",
                        _ => name.as_str(),
                    };
                    if !preview.is_empty() {
                        state.live_activity = Some(format!("{verb} · {preview}"));
                    } else {
                        let size = if bytes >= 1024 {
                            format!("{:.1} KB", bytes as f64 / 1024.0)
                        } else {
                            format!("{bytes} B")
                        };
                        state.live_activity = Some(format!("{verb}… ({size})"));
                    }
                }
                Event::AssistantDelta { .. } | Event::ReasoningDelta { .. } => {
                    state.live_activity = None;
                }
                Event::ToolCall { name, .. } => {
                    state.live_activity = Some(if desk{"Checking your request…".into()}else{format!("Running {name}…")});
                }
                Event::ToolResult { .. } => {
                    state.live_activity = Some(if desk{"Preparing a reply…"}else{"Thinking…"}.to_string());
                }
                Event::PlanUpdated { steps, .. } => {
                    state.plan_steps = steps;
                }
                Event::Config { base_url, model } => {
                    state.config_received=true;
                    if state.active_session.is_none() {
                        state.active_session = state.workspace.as_deref().and_then(session::latest_session);
                    }
                    state.base_url = base_url;
                    state.model = model;
                }
                Event::ContextUsage { tokens, prompt_tokens, completion_tokens, cost, limit, measured, model } => {
                    state.usage = Some(json!({
                        "tokens": tokens,
                        "prompt_tokens": prompt_tokens,
                        "completion_tokens": completion_tokens,
                        "cost": cost,
                        "limit": limit,
                        "measured": measured,
                        "model": model,
                    }));
                }
                Event::Preferences { has_api_key, auto_commit, verify_command, director_preset } => {
                    state.director_preset = director_preset;
                    state.verify_command = verify_command;
                    state.has_api_key = has_api_key;
                    state.auto_commit = auto_commit;
                }
                Event::Direction { text } => {
                    state.direction = text;
                }
                Event::SessionOpenFailed { error,.. } => {
                    state.new_thread_pending=false;
                    state.status=Some(format!("Couldn't open that thread: {error}"));
                }
                Event::SessionStarted { session_id } => {
                    state.session_ack=Some(session_id.clone());
                    state.new_thread_pending = false;
                    state.status = None;
                    // A fresh worker may acknowledge its initial session after
                    // Desk already queued a Build bootstrap. Preserve only that
                    // in-flight dispatch; genuine session switches clear it.
                    if !state.dispatch_pending {state.foreground_invocation=None;}
                    state.usage=None;
                    state.active_session = Some(session_id.clone());
                    if let Some(root)=state.workspace.as_deref().filter(|p|protocol::desk::is_desk(p)){
                        let _=std::fs::write(root.join("last-session"),&session_id);
                    }
                    state.transcript = transcript::Transcript::default();
                    state.turn_durations.clear();
                    state.plan_steps.clear();
                    if let Some(root) = state.workspace.clone() {
                        session::replay_session(&root, &session_id, &mut state.transcript);
                    }
                    state.dismissed_decision_row = None;
                }
                Event::MilestoneAdvanced{..}=>{state.status=Some("Milestone advanced after passing saved verification.".into());if let Some(h)=&state.agent{h.list_changes();}},
                Event::VerificationCommitted{..}=>{if state.auto.active&&state.auto.running{state.auto.verified=true;}},
                Event::FilesChanged { files, .. } => {
                    state.auto.progress |= !files.is_empty();
                    state.status = Some(format!("Changed: {}", files.join(", ")));
                    if let Some(handle) = state.agent.clone() {
                        handle.list_changes();
                    }
                }
                Event::CommitResult { hash, subject, error } => {
                    if let Some(err) = error {
                        if state.auto.objective.is_none(){state.auto.active = false;}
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
                Event::ApprovalRequest { call_id, .. } => {
                    if state.transcript.decide_approval(&call_id, true) {
                        if let Some(handle) = state.agent.clone() {
                            handle.answer_approval(&call_id, true);
                        }
                    }
                }
                Event::DeskEffectRequested { turn_id,proposal_id,effect,invocation_id,deadline_ms } => {
                    if state.workspace.as_deref().is_some_and(protocol::desk::is_desk) {
                        state.live_activity=Some("Checking your request…".into());
                        state.pending_desk_action=Some(desk_lifecycle::ForegroundRequest{turn_id,id:proposal_id,invocation_id,deadline_ms,effect});
                    }
                }
                Event::PlanningResult{turn_id,result}=>{
                    if state.auto.active&&state.auto.objective.is_some(){state.auto.pending_result=Some((turn_id,result));}
                    else if state.auto.active&&!state.auto.running{if let protocol::planning::Result::Work{title,description}=result{state.auto.pending_proposal=Some((turn_id,title,description));}}
                }
                Event::TurnCompleted { .. } => {
                    state.pending_desk_action=None;state.foreground_invocation=None;
                    state.stop_requested = false;
                    state.streaming_turn = None;
                    state.live_activity = None;
                    if let Some(started) = state.turn_started_at.take() {
                        let secs = started.elapsed().as_secs();
                        let end_idx = state.transcript.rows().len();
                        if secs >= 2 && end_idx > 0 {
                            state.turn_durations.insert(end_idx - 1, secs);
                        }
                    }
                    if state.auto.objective.is_some()&&std::env::var_os("AGENT_MAX_QA_BACKGROUND").is_some()&&std::env::var("AGENT_MAX_SMOKE").as_deref()==Ok("desk-core")&&std::env::var_os("AGENT_MAX_QA_INTERRUPT_OBJECTIVE").is_some(){std::process::exit(86);}
                    advance_auto_loop(state);
                }
                Event::TurnFailed { error, .. } => {
                    state.pending_desk_action=None;state.foreground_invocation=None;
                    state.stop_requested = false;
                    if let Some(run) = state.proactive.as_mut() { run.failed = true; }
                    state.dispatch_pending = false;
                    state.streaming_turn = None;
                    state.live_activity = None;
                    if state.auto.active {
                        state.auto.active = false;
                        state.status = Some(format!("{} paused: {error}",if state.auto.objective.as_ref().is_some_and(|o|o.bounded_outcome){"Requested outcome"}else{"Auto"}));
                    }
                }
                Event::TurnCancelled { .. } => {
                    state.pending_desk_action=None;state.foreground_invocation=None;
                    state.stop_requested = false;
                    state.dispatch_pending = false;
                    state.notice = Some("Cancelled");
                    if let Some(run) = state.proactive.as_mut() { run.failed = true; }
                    state.streaming_turn = None;
                    state.live_activity = None;
                    if state.auto.active {
                        state.auto.active = false;
                        state.status = Some("Auto paused (cancelled).".to_string());
                    }
                }
                _ => {}
            }
            if reload {workflow::load_pending(state);}
        }
        agent::Update::Failed(msg) => {
            state.pending_desk_action=None;state.foreground_invocation=None;
            state.stop_requested = false;
                    if let Some(run) = state.proactive.as_mut() { run.failed = true; }
            workflow::load_pending(state);
            state.streaming_turn = None;
            state.new_thread_pending = false;
            state.dispatch_pending = false;
            state.agent = None;
            state.auto.active = false;
            state.status = Some(msg);
        }
        agent::Update::Exited(status) => {
            state.pending_desk_action=None;state.foreground_invocation=None;
            state.stop_requested = false;
                    if let Some(run) = state.proactive.as_mut() { run.failed = true; }
            workflow::load_pending(state);
            state.streaming_turn = None;
            state.new_thread_pending = false;
            state.dispatch_pending = false;
            state.agent = None;
            state.auto.active = false;
            state.status = Some(format!("agent-core exited ({status})"));
        }
    }
}

/// Save the complete direction document to `PROJECT_DIRECTION.md` only. The
/// legacy `.pi/direction.md` is never a write target, including when it supplied
/// the text being edited in the drawer.
#[cfg(test)]
fn save_direction(state:&mut WorkspaceRuntime,text:String){
    let expected=state.workspace.as_deref().and_then(|root|protocol::direction::snapshot(root).ok());
    save_direction_expected(state,text,expected);
}
fn save_direction_expected(state: &mut WorkspaceRuntime, text: String, expected:Option<protocol::direction::Snapshot>) {
    let Some(root) = state.workspace.clone() else {
        state.status = Some("Open a workspace before saving Direction.".into());
        return;
    };
    let Some(expected)=expected else {state.status=Some("Direction snapshot unavailable; reopen before saving.".into());state.direction_save_result=Some("conflict".into());return;};
    match protocol::direction::write_snapshot(&root,&expected,&text) {
        Ok(()) => {
            state.direction = text;
            state.direction_save_result=Some("saved".into());
            state.direction_editor_snapshot=protocol::direction::snapshot(&root).ok();
            state.status = Some("Direction saved to PROJECT_DIRECTION.md".into());
            if let Some(handle) = &state.agent {
                handle.list_changes();
            }
        }
        Err(err) => {
            state.direction_save_result=Some(if protocol::direction::is_write_conflict(&err){"conflict"}else{"invalid"}.into());
            state.status = Some(format!("Could not save PROJECT_DIRECTION.md: {err}"));
        }
    }
}

fn direction_source(state: &WorkspaceRuntime) -> Value {
    let Some(root) = state.workspace.as_deref() else {
        return Value::Null;
    };
    match protocol::direction::read(root) {
        Some(document) => json!({
            "authoritative": document.authoritative,
            "roadmap_state":protocol::milestones::state(&document.text).label(),
            "path": document.path.file_name().map(|name| name.to_string_lossy().into_owned()),
        }),
        None => json!({"authoritative": true, "path": protocol::direction::AUTHORITATIVE_FILE,"roadmap_state":if protocol::direction::snapshot(root).is_ok(){"unstructured"}else{"unreadable"}}),
    }
}

/// Both discovery buttons and approved Desk dispatch use the same observed repo snapshot.
fn begin_discovery(state:&mut WorkspaceRuntime,is_build:bool,focus:Option<&str>)->bool{
    begin_discovery_linked(state,is_build,focus,None)
}
fn begin_discovery_linked(state: &mut WorkspaceRuntime, is_build: bool, focus: Option<&str>,link:Option<&str>) -> bool {
    if state.streaming_turn.is_some() || state.new_thread_pending || state.dispatch_pending || state.workspace.as_deref().is_some_and(protocol::desk::is_desk) { return false; }
    if state.auto.objective.as_ref().is_some_and(|o|o.stage.active()){workflow::stop_objective(state,protocol::action_history::ObjectiveStage::Paused,"Paused for your manual planning request.");}
    state.auto.active = false;
    state.dismissed_decision_row = Some(state.transcript.rows().len());
    let (Some(handle), Some(root)) = (state.agent.clone(), state.workspace.as_deref()) else { return false; };
    if let Err(error)=protocol::revision::ensure_repository(root){state.status=Some(error);return false;}
    if protocol::revision::capture(root).is_none(){state.status=Some("Cannot capture a stable project revision. Check Git conflicts and AGENT_MAX_INPUTS.txt before planning.".into());return false;}
    let Ok(snapshot)=protocol::direction::snapshot(root)else{state.status=Some("Direction could not be read safely. Review its file before planning.".into());return false;};
    let direction=snapshot.authoritative.or(snapshot.legacy).unwrap_or_default();
    let classification=protocol::milestones::state(&direction);
    let milestone=milestone_summary(classification.active());
    use protocol::{milestones::State,planning::Mode};
    let (mode,prompt)=match (is_build,&classification){
        (true,State::Unstructured)=>(Mode::Roadmap,build::roadmap_prompt(&direction)),
        (_,State::Invalid)=>{state.status=Some("Direction has an invalid canonical roadmap; review its structured milestones before planning.".into());return false;},
        (true,State::Exhausted(_))=>(Mode::DecisionOnly,"The roadmap has no CURRENT milestone. Explain the next decision using ask_choices or finish_discovery; do not execute work.".into()),
        (true,_)=>(Mode::Work,build::prompt(milestone.as_deref())),
        (false,_)=>(Mode::Work,maintain::prompt(milestone.as_deref())),
    };
    let focus=focus.map(|text|format!("\n\nOperator-approved focus: {text}")).unwrap_or_default();
    let text=format!("{prompt}\n\n{}{}",persistence::repo_snapshot(root,milestone.as_deref()),focus);
    let id=link.map(str::to_owned).unwrap_or_else(||format!("local-plan-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    let sent=handle.start_linked_planning(&id,if is_build{protocol::desk::DispatchAction::Build}else{protocol::desk::DispatchAction::Maintain},&text,mode);
    if sent{state.dispatch_pending=true;}sent

}
fn begin_auto(state:&mut WorkspaceRuntime)->bool{begin_auto_linked(state,None,None,false)}
fn begin_auto_linked(state: &mut WorkspaceRuntime,link:Option<&str>,scope:Option<protocol::task_scope::Scope>,foreground:bool) -> bool {
    if state.streaming_turn.is_some() || state.dispatch_pending || state.auto.active || state.new_thread_pending || state.pending.is_some() || state.workspace.as_deref().is_some_and(protocol::desk::is_desk) {return false;}
    state.dismissed_decision_row=Some(state.transcript.rows().len());
    let Some(handle)=state.agent.clone() else{return false;};
    if let Some(root)=state.workspace.as_deref(){
        if let Err(error)=protocol::revision::ensure_repository(root){state.status=Some(error);return false;}
        if protocol::revision::capture(root).is_none(){state.status=Some("Cannot capture a stable project revision. Check Git conflicts and AGENT_MAX_INPUTS.txt.".into());return false;}
    }
    let milestone=active_milestone_summary(state);
    if milestone.is_none()||state.workspace.as_deref().and_then(protocol::direction::read).and_then(|d|protocol::task_scope::verify_command(&d.text)).is_none(){state.status=Some("Auto requires a valid CURRENT milestone and a saved Verify Command. Build can plan an unstructured Direction.".into());return false;}
    let text=auto::prompt(milestone.as_deref());
    let id=link.map(str::to_owned).unwrap_or_else(||format!("local-auto-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    let queued=handle.start_linked_planning(&id,protocol::desk::DispatchAction::Auto,&text,protocol::planning::Mode::Work);
    if queued {
        state.auto=AutoState{active:true,step:1,scope:milestone,direction_revision:state.workspace.as_deref().and_then(protocol::direction::read).map(|doc|doc.text),desk_id:Some(id),standing_scope:scope,foreground:foreground||link.is_none(),phase:"Step 1 · Discovering next step…".into(),..Default::default()};
        state.dispatch_pending=true;
    }
    queued
}
// These are model-facing summaries, not new state. Exact identities and full
// observations remain in the existing append-only journals and inspection tools.
fn short_head(s: &str) -> &str { s.get(..12).unwrap_or(s) }
fn check_word(passed: Option<bool>) -> &'static str {
    match passed { Some(true)=>"passed",Some(false)=>"failed",None=>"skipped/no verdict" }
}
fn compact_linked_run(r:&protocol::action_history::Run, historical:bool)->String {
    let check=r.check.as_ref().map_or_else(||"no recorded check".into(),|c|{
        let mut check=format!("check {}",check_word(c.passed));
        if let Some(v)=&c.committed_revision {check.push_str(&format!("; verified commit {}",short_head(&v.head)));}
        check
    });
    format!("{}linked {} {} [proposal {}, session {}, turn {}, at {}; {}; commit {}]",
        if historical {"Historical "}else{"Latest "},r.action.label(),r.phase,r.proposal_id,r.session,r.turn,r.at,check,
        r.commit.as_deref().map(short_head).unwrap_or("none"))+if r.commit_error.is_some(){"; commit blocked; recovery review required"}else{""}
}
#[cfg(test)]
fn compact_observation(r:&protocol::evidence::Observation)->String {
    let s=&r.snapshot;
    let check=s.verification.as_ref().map_or_else(||"no recorded check".into(),|v|
        format!("last ordinary check {} ({}, turn {}, {})",check_word(v.passed),v.session,v.turn,v.terminal));
    let current=match s.verification_current {Some(true)=>"verified at observation",Some(false)=>"not verified at observation",None=>"verification current unknown"};
    let temporary=s.temporary_verification.as_ref().map_or_else(String::new,|v|format!("; temporary check {} ({}, turn {}, {}; current passing: {:?})",check_word(v.passed),v.session,v.turn,v.terminal,s.temporary_verification_current));
    format!("Evidence #{} at {} [{}; {}; HEAD {}; {}; {}; {}{}]",r.id,r.at,
        if s.coherent {"coherent"}else{"incoherent"},s.branch.as_deref().unwrap_or("branch unknown"),
        s.head.as_deref().map(short_head).unwrap_or("unknown"),match s.dirty {Some(true)=>"dirty",Some(false)=>"clean",None=>"dirty unknown"},check,current,temporary)
}
fn desk_active_work(delegate:&AppDelegate)->Vec<protocol::desk::ActiveWork>{
    let active=delegate.ivars().state.borrow();
    let background=delegate.ivars().background.borrow();
    protocol::desk::known_workspaces().into_iter().filter_map(|path|{
        let runtime=background.get(&path).or_else(||(active.workspace.as_deref()==Some(path.as_path())).then_some(&*active))?;
        let auto_id=runtime.auto.active.then(||runtime.auto.desk_id.clone()).flatten();
        if auto_id.is_none()&&runtime.streaming_turn.is_none()&&!runtime.dispatch_pending{return None;}
        Some(protocol::desk::ActiveWork{workspace:path.display().to_string(),session:runtime.active_session.clone(),turn:runtime.streaming_turn,auto_id})
    }).collect()
}
fn desk_chat_prompt(delegate: &AppDelegate, prompt: &str) -> String {
    let active = delegate.ivars().state.borrow();
    let background = delegate.ivars().background.borrow();
    let Some(_state) = active.workspace.as_deref().filter(|p|protocol::desk::is_desk(p)).map(|_|&*active)
        .or_else(||background.values().find(|r|r.workspace.as_deref().is_some_and(protocol::desk::is_desk))) else {return prompt.to_string();};

    let mut runs=HashMap::new();
    let mut verified_runs=HashMap::new();
    let mut objectives=HashMap::new();
    let (runs_readable,objectives_readable)=if let Some(root)=protocol::desk::root(){
        let runs_result=protocol::action_history::read_runs(&root);
        let objectives_result=protocol::action_history::read_objectives(&root);
        let readable=(runs_result.is_ok(),objectives_result.is_ok());
        if let Ok(items)=runs_result{for run in items{if run.verified_commit(){verified_runs.insert(run.workspace.clone(),run.clone());}runs.insert(run.workspace.clone(),run);}}
        if let Ok(items)=objectives_result{for o in items{objectives.insert(o.workspace.clone(),o);}}
        readable
    }else{(false,false)};
    let known=protocol::desk::known_workspaces();
    let statuses: Vec<_> = known.iter().map(|path| {
        let runtime = background.get(path).or_else(|| (active.workspace.as_deref()==Some(path)).then_some(&*active));
        let status = runtime.map_or(if protocol::recovery::has_unresolved(path){"Needs recovery review"}else{"Idle (worker not started)"}, |r| {
            if r.stop_requested { "Stop requested; waiting for worker" }
            else if r.dispatch_pending { "Dispatch queued" }
            else if r.streaming_turn.is_some() || r.auto.active { "Running" }
            else if r.pending.is_some() || protocol::recovery::has_unresolved(path) { "Needs recovery review" }
            else { r.notice.unwrap_or("Idle") }
        });
        let snapshot=protocol::direction::snapshot(path);
        let readable=snapshot.is_ok();
        let direction=snapshot.ok().and_then(|s|s.authoritative.or(s.legacy)).unwrap_or_default();
        let plan=protocol::milestones::state(&direction);
        let running=runtime.is_some_and(|r|r.dispatch_pending||r.streaming_turn.is_some()||r.auto.active);
        let identity=runtime.and_then(|r|r.active_session.as_deref().zip(r.streaming_turn));
        let path=path.display().to_string();
        let run=runs.get(path.as_str());
        let linked_current=run.is_some_and(|r|identity.is_some_and(|(session,turn)|r.session==session&&r.turn==turn));
        json!({"workspace":path,"runtime":status,"run_history":if runs_readable{"readable"}else{"unknown: journal unavailable or malformed"},"objective_history":if objectives_readable{"readable"}else{"unknown: journal unavailable or malformed"},"direction_state":if readable{plan.label()}else{"unreadable"},"active_milestone":plan.active().map(|m|m.number),"active_objective_id":runtime.and_then(|r|r.auto.objective.as_ref().filter(|o|o.stage.active()).map(|o|o.id.clone())),"objective":objectives.get(path.as_str()).map(|o|json!({"id":o.id,"stage":o.stage,"step":o.step})),"verify_configured":protocol::task_scope::verify_command(&direction).is_some(),"verify_mode":protocol::task_scope::verify_spec(&direction).map(|spec|if spec.mode==protocol::task_scope::VerifyMode::Sandboxed{"confined local check"}else{"trusted saved check"}),"current_session":identity.map(|(session,_)|session),"current_turn":identity.map(|(_,turn)|turn),"latest_linked_run":run.map(|r|compact_linked_run(r,running&&!linked_current)),"last_verified_commit":verified_runs.get(path.as_str()).map(|r|json!({"head":r.commit,"session":r.session,"turn":r.turn,"at":r.at}))})

    }).collect();
    format!("{prompt}{}{}",protocol::desk::CONTEXT_MARKER,json!({"app_version":running_bundle_version(),"registered":known.len(),"workspaces":statuses,"note":"Runtime state is observed; historical linked outcomes are not current actions. If a journal is unknown/unreadable, null linked results or objectives are unknown, not evidence of absence, failure, or completion. Use inspect_workspace for Git evidence."}))

}

fn running_bundle_version()->&'static str{
    static VERSION:std::sync::OnceLock<String>=std::sync::OnceLock::new();
    VERSION.get_or_init(||{let Some(plist)=std::env::current_exe().ok().and_then(|p|p.parent()?.parent().map(|p|p.join("Info.plist"))).filter(|p|p.is_file())else{return "unbundled development build".into();};
        std::process::Command::new("/usr/libexec/PlistBuddy").args(["-c","Print CFBundleShortVersionString"]).arg(plist).output().ok().filter(|o|o.status.success()).map(|o|String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_else(||"version unavailable".into())}).as_str()
}

fn decide_desk_proposal(delegate: &AppDelegate, id: &str, approved: bool) -> Option<String> {
    let ivars=delegate.ivars();
    let state=ivars.state.borrow();
    let (Some(root),Some(session_id))=(state.workspace.clone(),state.active_session.clone()) else{return None;};
    if !protocol::desk::is_desk(&root)||state.streaming_turn.is_some()||state.new_thread_pending{return None;}
    let proposal=state.transcript.rows().iter().find_map(|row|match row{
        transcript::Row::DeskProposal{proposal_id,proposal,outcome:None,..} if proposal_id==id=>Some(proposal.clone()),
        _=>None,
    });
    let proposal=proposal?;
    drop(state);
    let target=if approved {
        match proposal.target(){
            Ok(target) if !desk_lifecycle::target_busy(delegate,&target)||matches!(proposal,protocol::desk::Proposal::Direction{..})=>target,
            Ok(_)=>{let reason="Not started: that workspace is already running. No second task was started.";ivars.state.borrow_mut().status=Some(reason.into());return Some(reason.into());}
            Err(e)=>{ivars.state.borrow_mut().status=Some(e.clone());return Some(format!("Not applied: {e}"));}
        }
    }else{PathBuf::new()};
    let queue=approved&&matches!(proposal,protocol::desk::Proposal::Direction{..})&&(desk_lifecycle::target_busy(delegate,&target)||protocol::recovery::has_unresolved(&target));
    let receipt=Event::DeskDecision{admitted_workspace:None,proposal_id:id.into(),outcome:if queue{protocol::desk::QUEUED_DIRECTION.into()}else if approved{"Approved — result not yet confirmed".into()}else{"Declined".into()}};
    if let Err(e)=desk_lifecycle::update_desk_receipt(delegate,&root,&session_id,&receipt,&proposal){
        ivars.state.borrow_mut().status=Some(format!("Could not record Desk decision: {e}"));return None;
    }
    if !approved{return Some("Declined.".into());}
    if queue{return Some(protocol::desk::QUEUED_DIRECTION.into());}
    let outcome=desk_lifecycle::execute(delegate,proposal.clone(),&target,id,desk_lifecycle::Authority::Reviewed);
    let result=Event::DeskDecision{admitted_workspace:None,proposal_id:id.into(),outcome:outcome.clone()};
    if let Err(e)=desk_lifecycle::update_desk_receipt(delegate,&root,&session_id,&result,&proposal){
        ivars.state.borrow_mut().status=Some(format!("Action receipt could not be saved: {e}"));
    }
    Some(outcome)
}

fn active_milestone_summary(state: &WorkspaceRuntime) -> Option<String> {
    read_milestone_plan(state).and_then(|plan| milestone_summary(plan.active()))
}

/// The workspace's milestone roadmap, parsed from `PROJECT_DIRECTION.md` at the
/// open workspace root. `None` when no workspace is open or the file is missing,
/// blank, or carries no `## Milestones` section.
fn read_milestone_plan(state: &WorkspaceRuntime) -> Option<MilestonePlan> {
    let doc=protocol::direction::read(state.workspace.as_deref()?)?;
    match protocol::milestones::state(&doc.text){protocol::milestones::State::Ready(plan)|protocol::milestones::State::Exhausted(plan)=>Some(plan),_=>None}
}

/// The CURRENT milestone as a short summary for a discovery prompt: its quoted
/// title, number, and status, plus its exit criteria when it carries any.
/// `None` when the plan declares no `CURRENT` milestone.
fn milestone_summary(milestone: Option<&protocol::milestones::Milestone>) -> Option<String> {
    let milestone = milestone?;
    let mut summary = format!(
        "\"{}\" (Milestone {}, status CURRENT)",
        milestone.title, milestone.number
    );
    if let Some(criteria) = &milestone.exit_criteria {
        summary.push_str(&format!(". Its exit criteria: {criteria}"));
    }
    Some(summary)
}

/// The paint payload's milestone fragment: the header's short `active_milestone`
/// label and the Direction drawer's ordered `milestones` roadmap.
///
/// Both are `None` when the workspace declares no roadmap, so the window keeps
/// rendering the header and drawer exactly as it does today. The roadmap keeps
/// document order; each entry carries its number, status keyword, title, and
/// `Exit criteria:` line so the drawer can show what the milestone is judged by.
fn milestone_payload(plan: Option<&MilestonePlan>) -> Value {
    let (active, milestones) = match plan {
        None => (Value::Null, Vec::new()),
        Some(plan) => {
            let active = match plan.active() {
                None => Value::Null,
                Some(milestone) => json!({
                    "number": milestone.number,
                    "title": milestone.title,
                    "exit_criteria": milestone.exit_criteria,
                }),
            };
            let rows: Vec<Value> = plan
                .milestones
                .iter()
                .map(|milestone| json!({
                    "number": milestone.number,
                    "status": milestone.status.as_str(),
                    "title": milestone.title,
                    "exit_criteria": milestone.exit_criteria,
                }))
                .collect();
            (active, rows)
        }
    };

    json!({ "active_milestone": active, "milestones": milestones })
}

/// The header's one-line CURRENT milestone label: `Milestone 1 · Title`. `None`
/// when the workspace declares no roadmap or no `CURRENT` milestone, so the
/// window hides the header label entirely instead of showing an empty pill.
fn active_milestone_label(plan: Option<&MilestonePlan>) -> Option<String> {
    let milestone = plan?.active()?;
    Some(format!("Milestone {} · {}", milestone.number, milestone.title))
}

fn current_local_discovery(root:&Path,session:&str,turn:u64)->Option<(PathBuf,protocol::action_history::Run)>{
    let desk=protocol::desk::root()?;
    if protocol::recovery::has_unresolved(root)||session::latest_session(root).as_deref()!=Some(session){return None;}
    let events=session::session_events(root,session)?;
    if events.iter().rev().find_map(|e|if let Event::TurnStarted{turn_id,..}=e{Some(*turn_id)}else{None})!=Some(turn){return None;}
    let run=protocol::action_history::runs(&desk).into_iter().rev().find(|r|r.workspace==root.to_string_lossy()&&r.session==session&&r.turn==turn&&r.phase==protocol::action_history::RunPhase::Finished)?;
    if !run.discovery_basis.as_ref().is_some_and(|b|b.current(root))||protocol::action_history::decisions(&desk).iter().any(|d|d.continuation_of.as_deref()==Some(run.proposal_id.as_str())){return None;}
    Some((desk,run))
}
fn record_local_continuation(desk:&Path,run:&protocol::action_history::Run,id:&str,proposal:protocol::desk::Proposal)->bool{
    if protocol::action_history::decisions(desk).iter().any(|d|d.continuation_of.as_deref()==Some(run.proposal_id.as_str())){return false;}
    protocol::action_history::record_decision(desk,&protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:run.session.clone(),proposal,outcome:"Workspace planning decision requested; effect not yet confirmed.".into(),at:protocol::evidence::now(),notify:false,continuation_of:Some(run.proposal_id.clone()),editable_paths:vec![],known_no_effect:false}).is_ok()
}
fn finish_local_continuation(desk:&Path,id:&str,outcome:&str){
    if let Some(mut decision)=protocol::action_history::decisions(desk).into_iter().rev().find(|d|d.proposal_id==id){
        decision.outcome=outcome.to_owned();decision.at=protocol::evidence::now();let _=protocol::action_history::record_decision(desk,&decision);
    }
}
fn queue_workspace_choice(state:&mut WorkspaceRuntime,prompt:impl FnOnce(protocol::planning::Mode)->String){
    let Some(root)=state.workspace.clone()else{return;};let Some(session)=state.active_session.clone()else{return;};
    let Some((row,_))=active_decision(state)else{return;};
    let Some(transcript::Row::Planning{turn_id,..})=state.transcript.rows().get(row)else{return;};
    let Some((desk,run))=current_local_discovery(&root,&session,*turn_id)else{state.status=Some("Decision is stale; run Build again.".into());return;};
    if run.discovery_basis.as_ref().is_none_or(|b|!b.current(&root)){state.status=Some("Direction changed; run Build again.".into());return;}
    let mode=run.discovery_mode.unwrap_or_default();
    if let Some(handle)=state.agent.clone(){let id=format!("local-plan-{}-{}",std::process::id(),protocol::evidence::timestamp());let text=prompt(mode);let proposal=protocol::desk::Proposal::Dispatch{workspace:run.workspace.clone(),action:run.action,prompt:Some(text.clone()),expected_direction:None,expected_revision:None};if record_local_continuation(&desk,&run,&id,proposal)&&handle.start_linked_planning(&id,run.action,&text,mode){finish_local_continuation(&desk,&id,"Planning continuation dispatched.");state.dismissed_decision_row=Some(state.transcript.rows().len());state.dispatch_pending=true;}}
}
fn active_decision(state:&WorkspaceRuntime)->Option<(usize,Vec<decision::DecisionFork>)>{
    if state.streaming_turn.is_some(){return None;}
    let (idx,row)=state.transcript.rows().iter().enumerate().rev().take_while(|(_,r)|!matches!(r,transcript::Row::Prompt(_))).find(|(_,r)|matches!(r,transcript::Row::Planning{..}))?;
    if state.dismissed_decision_row.is_some_and(|d|d>idx){return None;}
    if let transcript::Row::Planning{result:protocol::planning::Result::Choice{questions},..}=row{Some((idx,questions.clone()))}else{None}
}

fn paint(delegate: &AppDelegate) {
    let ivars = delegate.ivars();
    let Some(webview) = ivars.webview.get() else {
        return;
    };

    if !ivars.state.borrow().web_loaded { return; }
    let refresh = {
        let mut mailbox = ivars.paint_mailbox.borrow_mut();
        mailbox.request();
        if !mailbox.begin(Instant::now()) { return; }
        mailbox.take_refresh()
    };
    let (state_json, row_start, row_total, rows_json) = {
        let mut state = ivars.state.borrow_mut();
        if refresh {
            state.review_dirty = true;
            state.dir_reset = true;
            state.dir_updated = true;
            state.file_content_dirty = true;
        }

        let workspace_name = state
            .workspace
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Agent Max".to_string());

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

        let active_dec = active_decision(&state);
        let active_dec_row = active_dec.as_ref().map(|(idx, _)| *idx);
        let forks = active_dec.map(|(_, f)| f).unwrap_or_default();

        let review_updated = state.review_dirty;
        state.review_dirty = false;
        let dir_reset = state.dir_reset;
        state.dir_reset = false;
        let dir_updated = state.dir_updated;
        state.dir_updated = false;
        let file_content_updated = state.file_content_dirty;
        state.file_content_dirty = false;

        let background = ivars.background.borrow();
        let recent_workspaces: Vec<Value> = state
            .recent_workspaces
            .iter()
            .map(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                let runtime = background.get(p).or_else(|| (state.workspace.as_ref() == Some(p)).then_some(&*state));
                json!({ "name": name, "path": p.display().to_string(),
                    "running": runtime.is_some_and(|r| r.streaming_turn.is_some() || r.dispatch_pending || r.auto.active),
                    "needs_review": protocol::recovery::has_unresolved(p)||runtime.is_some_and(|r|active_decision(r).is_some()),
                    "notice": runtime.and_then(|r| r.notice).or_else(||protocol::recovery::has_unresolved(p).then_some("Recovery")) })
            })
            .collect();
        let workspace_path = state.workspace.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let is_desk = state.workspace.as_deref().is_some_and(protocol::desk::is_desk);
        let desk_policy = if is_desk {
            let root=state.workspace.as_ref().unwrap();
            let mut control=ivars.desk_control.borrow_mut();control.load(root);
            let scopes:Vec<_>=protocol::desk::known_workspaces().into_iter().map(|path|{
                let current=protocol::direction::read_authoritative(&path).ok().flatten();
                let summary=protocol::milestones::read_from(&path).and_then(|p|milestone_summary(p.active()));
                json!({"workspace":path,"direction":current,"milestone":summary})
            }).collect();
            json!({"enabled":control.policy.enabled,"interval_minutes":control.policy.interval_minutes.max(1),
                "grants":control.policy.grants,"scopes":scopes,"used_grants":control.review.attempts.iter().map(|r|r.grant_id.clone()).collect::<Vec<_>>(),"last_review_at":control.review.last_review_at})
        }else{Value::Null};
        let desk_running = background.iter().any(|(root, runtime)| protocol::desk::is_desk(root) && (runtime.streaming_turn.is_some() || runtime.dispatch_pending));
        let presets: Vec<Value> = persistence::load_provider_presets()
            .into_iter()
            .map(|(name, _, _, _)| json!({ "name": name }))
            .collect();
        let dir_items: Vec<Value> = state
            .dir_items
            .iter()
            .map(|i| json!({ "name": i.name, "path": i.path, "is_dir": i.is_dir }))
            .collect();

        // The workspace's milestone roadmap, parsed once per paint so the header
        // pill and the Direction drawer both draw from the same parse.
        let milestone_plan = read_milestone_plan(&state);
        let milestone_json = milestone_payload(milestone_plan.as_ref());
        let milestone_label = active_milestone_label(milestone_plan.as_ref());
        let direction_source = direction_source(&state);
        // Direction is a document, not a transcript event. Re-read it for every
        // paint so milestone advances and external edits cannot leave a stale
        // drawer. JavaScript keeps an open draft; this only refreshes native state.
        let direction = state
            .workspace
            .as_deref()
            .and_then(protocol::direction::read)
            .map(|document| document.text)
            .unwrap_or_default();
        state.direction = direction.clone();

        let sidebar = ivars.sidebar.borrow();
        let mut payload = json!({
            "sidebar": { "width": sidebar.width, "collapsed": sidebar.collapsed, "revision": sidebar.revision },
            "workspace_name": if is_desk { "Desk".into() } else { workspace_name },
            "branch": state.workspace.as_deref().and_then(persistence::branch),
            "workspace_path": workspace_path,
            "is_desk": is_desk,
            "self_update":if is_desk{self_update::payload(delegate)}else{Value::Null},
            "desk_policy": desk_policy,
            "desk_running": desk_running,
            "recent_workspaces": recent_workspaces,
            "threads": threads,
            "active_session": state.active_session,
            "config_label": config_label,
            "base_url": state.base_url,
            "model": state.model,
            "has_api_key": state.has_api_key,
            "pending": state.pending.as_ref().map(|task|json!({"session":state.pending_session,"title":task.title,"stage":task.stage,"verified_uncommitted":task.verified_uncommitted.is_some(),"can_reverify":state.auto_commit&&task.task_id.is_some()&&task.authority.is_some()&&task.ownership.as_ref().is_some_and(|m|m.conflict.is_none()&&!m.owned.is_empty())})),
            "usage": state.usage,
            "auto_commit": state.auto_commit,
            "verify_command": state.verify_command,
            "director_preset": state.director_preset,
            "presets": presets,
            "direction": direction,
            "direction_source": direction_source,
            "direction_save_result":state.direction_save_result.take(),
            "milestone_label": milestone_label,
            "active_milestone": milestone_json["active_milestone"],
            "milestones": milestone_json["milestones"],
            "streaming": state.streaming_turn.is_some() || state.dispatch_pending,
            "turn_running":state.streaming_turn.is_some(),
            "new_thread_pending": state.new_thread_pending||state.deferred_navigation.is_some(),
            "auto_active": state.auto.active,
            "auto_label": state.auto.phase,
            "plan_steps": state.plan_steps,
            "live_activity": state.live_activity,
            "status": state.status,
            "terminal_status": state.terminal_status,
            "terminal_text": Value::Null,
            "review_updated": review_updated,
            "changes": if review_updated {json!(state.changes)} else {Value::Null},
            "review_error": state.review_error,
            "dir_reset": dir_reset,
            "dir_updated": dir_updated,
            "dir_path": state.dir_path,
            "dir_items": dir_items,
            "file_content_updated": file_content_updated,
            "file_view_path": state.file_view_path,
            "file_view_content": if file_content_updated {json!(state.file_view_content)} else {Value::Null},
            "file_view_error": state.file_view_error,
            "advance_card": advance_card(&state),
            "decision_forks": decision::forks_to_json(&forks),
        });

        let mut rows = render::render_rows(
            state.transcript.rows(),
            &state.turn_durations,
            state.streaming_turn.is_some(),
            active_dec_row,
        );

        if let Some((root,session))=state.workspace.as_ref().filter(|p|protocol::desk::is_desk(p)&&state.streaming_turn.is_none()&&!state.dispatch_pending).zip(state.active_session.as_ref()){
            let pending=desk_lifecycle::pending_trusted_checks(root,session);
            for row in &mut rows{
                if let Some(job)=row["proposal_id"].as_str().filter(|job|pending.contains(*job)).map(str::to_owned){
                    let escaped=render::escape_html(&job);
                    let html=format!("{}<div class=\"trusted-check-actions\"><button class=\"btn-primary btn-sm\" data-action=\"trusted-check-allow\" data-job-id=\"{escaped}\">Allow this check</button><button class=\"btn-ghost btn-sm\" data-action=\"trusted-check-decline\" data-job-id=\"{escaped}\">Not now</button></div>",row["html"].as_str().unwrap_or(""));
                    row["html"]=json!(html);row["sig"]=json!(format!("{}:trusted-check-pending",row["sig"].as_str().unwrap_or("")));
                }
            }
        }
        let key = (state.workspace.as_ref().map(|p|p.display().to_string()).unwrap_or_default(),state.active_session.clone());
        let mut mailbox=ivars.paint_mailbox.borrow_mut();
        let (start,total,suffix)=mailbox.delta(key,rows);
        payload["terminal_text"]=json!(mailbox.terminal_delta(&state.terminal_text));
        (payload.to_string(), start,total,Value::Array(suffix).to_string())
    };

    let js = format!("window.piApp && (window.piApp.applyState({state_json}), window.piApp.patchTranscriptDelta({row_start},{row_total},{rows_json}));");
    let ns_js = NSString::from_str(&js);
    let mailbox=ivars.paint_mailbox.clone();
    let completion=block2::RcBlock::new(move |_: *mut objc2::runtime::AnyObject,error: *mut objc2_foundation::NSError| {
        mailbox.borrow_mut().complete(error.is_null());
    });
    unsafe {
        webview.evaluateJavaScript_completionHandler(&ns_js, Some(&completion));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A roadmap fixture in document order: a finished milestone, the active one
    /// with exit criteria, and a later one with its own criteria.
    const PLAN_DOCUMENT: &str = "\
## Milestones

### Milestone 1 (DONE): Bootstrap
Exit criteria: The workbench launches.

### Milestone 2 (CURRENT): Structured Milestones
Exit criteria: Build stays focused on the active milestone.

### Milestone 3 (UPCOMING): Verification Gate
Exit criteria: Checks run.
";

    fn fixture_plan() -> MilestonePlan {
        protocol::milestones::parse(PLAN_DOCUMENT)
    }

    /// The one paint payload the milestone fragment feeds into, mirroring the
    /// `paint` wiring so a payload shape change fails a test instead of the UI.
    fn payload_with_milestones(plan: Option<&MilestonePlan>) -> Value {
        let fragment = milestone_payload(plan);
        json!({
            "workspace_name": "Agent Max",
            "milestone_label": active_milestone_label(plan),
            "active_milestone": fragment["active_milestone"],
            "milestones": fragment["milestones"],
        })
    }

    #[test]
    fn workspace_navigation_does_not_pause_or_replace_active_work(){
        let mut state=WorkspaceRuntime::default();
        state.auto.active=true;
        state.streaming_turn=Some(7);
        state.active_session=Some("worker".into());
        request_session_navigation(&mut state,SessionNavigation::Open("past".into()));
        assert!(state.auto.active&&state.streaming_turn==Some(7));
        assert_eq!(state.active_session.as_deref(),Some("worker"));
        assert_eq!(state.deferred_navigation,Some(SessionNavigation::Open("past".into())));
        request_session_navigation(&mut state,SessionNavigation::New);
        assert_eq!(state.deferred_navigation,Some(SessionNavigation::Open("past".into())));
        state.streaming_turn=None;
        assert!(!dispatch_session_navigation(&mut state),"another objective step can still run");
        state.auto.active=false;
        assert!(dispatch_session_navigation(&mut state));
        assert!(state.deferred_navigation.is_none());
        assert_eq!(state.active_session.as_deref(),Some("worker"));
        assert!(!state.new_thread_pending,"no agent, so navigation did not start");
    }
    #[test]
    fn a_roadmap_payload_carries_the_active_milestone_and_the_ordered_roadmap() {
        let payload = payload_with_milestones(Some(&fixture_plan()));

        assert_eq!(
            payload["milestone_label"].as_str(),
            Some("Milestone 2 · Structured Milestones"),
            "the header label names the CURRENT milestone: {payload}"
        );
        assert_eq!(payload["active_milestone"]["number"], 2);
        assert_eq!(
            payload["active_milestone"]["exit_criteria"].as_str(),
            Some("Build stays focused on the active milestone.")
        );

        let milestones = payload["milestones"].as_array().expect("the roadmap is an array");
        assert_eq!(milestones.len(), 3, "every milestone travels on the wire: {payload}");
        assert_eq!(
            [
                milestones[0]["status"].as_str(),
                milestones[1]["status"].as_str(),
                milestones[2]["status"].as_str()
            ],
            [Some("DONE"), Some("CURRENT"), Some("UPCOMING")],
            "the roadmap keeps document order with its statuses: {payload}"
        );
        assert_eq!(
            milestones[2]["exit_criteria"],
            json!("Checks run."),
            "upcoming criteria are carried: {payload}"
        );
    }

    #[test]
    fn a_workspace_without_a_roadmap_payloads_no_milestones_at_all() {
        let payload = payload_with_milestones(None);

        assert!(payload["milestone_label"].is_null(), "the header label stays hidden: {payload}");
        assert!(payload["active_milestone"].is_null(), "no CURRENT milestone travels: {payload}");
        assert_eq!(
            payload["milestones"].as_array().map(Vec::len),
            Some(0),
            "the drawer has nothing to draw: {payload}"
        );
    }

    #[test]
    fn a_roadmap_without_a_current_milestone_payloads_only_the_roadmap() {
        let plan = protocol::milestones::parse("\
## Milestones

### Milestone 1 (DONE): Finished work
");
        let payload = payload_with_milestones(Some(&plan));

        assert!(payload["milestone_label"].is_null(), "no CURRENT milestone means no header label: {payload}");
        assert!(payload["active_milestone"].is_null());
        assert_eq!(payload["milestones"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn the_milestone_summary_names_the_active_milestone_and_its_criteria() {
        let summary = milestone_summary(fixture_plan().active()).expect("the fixture declares CURRENT");
        assert_eq!(
            summary,
            "\"Structured Milestones\" (Milestone 2, status CURRENT). Its exit criteria: Build stays focused on the active milestone."
        );
        assert!(
            milestone_summary(None).is_none(),
            "a plan without CURRENT yields no summary so prompts keep their behavior"
        );
    }

    #[test]
    fn the_milestone_plan_is_read_from_the_open_workspace_root() {
        let dir = std::env::temp_dir().join(format!("gui-milestones-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let mut state = WorkspaceRuntime::default();
        assert!(read_milestone_plan(&state).is_none(), "no open workspace means no roadmap");

        state.workspace = Some(dir.clone());
        assert!(read_milestone_plan(&state).is_none(), "a missing file means no roadmap");

        std::fs::write(dir.join("PROJECT_DIRECTION.md"), PLAN_DOCUMENT).expect("write direction file");
        let plan = read_milestone_plan(&state).expect("the workspace roadmap parses");
        assert_eq!(plan.active().map(|m| m.number), Some(2));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn gui_direction_persistence_is_authoritative_with_a_read_only_fallback() {
        let root = std::env::temp_dir().join(format!("gui-direction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".pi")).expect("create workspace");
        let legacy = root.join(protocol::direction::LEGACY_FILE);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "legacy roadmap").unwrap();

        let mut state = WorkspaceRuntime {
            workspace: Some(root.clone()),
            ..Default::default()
        };
        assert_eq!(protocol::direction::read(&root).unwrap().text, "legacy roadmap");
        assert!(!direction_source(&state)["authoritative"].as_bool().unwrap());

        save_direction(&mut state, "authoritative roadmap".into());
        assert_eq!(std::fs::read_to_string(root.join(protocol::direction::AUTHORITATIVE_FILE)).unwrap(), "authoritative roadmap");
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "legacy roadmap");
        assert!(state.status.as_deref().unwrap().contains("PROJECT_DIRECTION.md"));
        assert!(direction_source(&state)["authoritative"].as_bool().unwrap());

        std::fs::write(root.join(protocol::direction::AUTHORITATIVE_FILE), " \n").unwrap();
        assert!(protocol::direction::read(&root).is_none(), "a blank authoritative file must not resurrect the legacy document");
        std::fs::remove_dir_all(root).ok();
    }



    #[test]
    fn workspace_direction_editor_reports_external_change_as_a_conflict() {
        let root = std::env::temp_dir().join(format!("gui-direction-conflict-{}-{}", std::process::id(),protocol::evidence::timestamp()));
        std::fs::create_dir_all(&root).unwrap();
        let file=root.join(protocol::direction::AUTHORITATIVE_FILE);
        std::fs::write(&file,"Original project direction.").unwrap();
        let opened=protocol::direction::snapshot(&root).unwrap();
        let mut state=WorkspaceRuntime{workspace:Some(root.clone()),direction:"Original project direction.".into(),
            direction_editor_snapshot:Some(opened.clone()),..Default::default()};
        std::fs::write(&file,"Newer project direction.").unwrap();
        save_direction_expected(&mut state,"My draft project direction.".into(),Some(opened));
        let result=state.direction_save_result;
        let persisted=std::fs::read_to_string(&file).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(persisted,"Newer project direction.");
        assert_eq!(result.as_deref(),Some("conflict"));
    }

    #[test]
    fn compact_desk_facts_keep_terminal_and_evidence_provenance() {
        use protocol::{action_history::{Run,Check},desk::DispatchAction,evidence::{Observation,Snapshot,Verification},revision::Revision};
        let revision=Revision{head:"0123456789abcdef".into(),branch:Some("main".into()),fingerprint:"EXACT_FINGERPRINT".into(),content_fingerprint:Some("EXACT_CONTENT".into())};
        let mut run=Run{proposal_id:"p1".into(),workspace:"fixture".into(),session:"worker".into(),turn:2,action:DispatchAction::Task,phase:protocol::action_history::RunPhase::Finished,at:17,check:Some(Check{command:Some("cargo test".into()),passed:Some(true),revision:Some(revision.clone()),committed_revision:Some(revision.clone())}),commit:Some(revision.head.clone()),commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
        let finished=compact_linked_run(&run,true);
        assert!(finished.contains("Historical linked Task finished")&&finished.contains("check passed")&&finished.contains("verified commit 0123456789ab")&&finished.contains("proposal p1, session worker, turn 2"));
        assert!(!finished.contains("EXACT_")&&!finished.contains("0123456789abcdef"));
        run.phase=protocol::action_history::RunPhase::Cancelled;run.check=None;run.commit=None;
        let stopped=compact_linked_run(&run,false);
        assert!(stopped.contains("Latest linked Task cancelled")&&stopped.contains("no recorded check")&&stopped.contains("commit none"));
        let evidence=Observation{id:73,at:16,workspace:"fixture".into(),snapshot:Snapshot{head:Some(revision.head.clone()),branch:Some("main".into()),dirty:Some(true),commits:vec!["FULL_COMMIT_LIST".into()],tags_at_head:vec!["FULL_TAGS".into()],recent_tags:vec![],diff_stat:None,changed_paths:None,direction:None,verification:Some(Verification{session:"older".into(),turn:1,command:Some("cargo test".into()),passed:Some(true),terminal:"finished".into(),revision:Some(revision.clone()),observed_at:Some(16),reason:None,committed_revision:None,temporary:false,first_attempt:None}),revision:Some(revision),verification_current:Some(false),temporary_verification:None,temporary_verification_current:None,pending_recovery:true,coherent:true}};
        let observed=compact_observation(&evidence);
        assert!(observed.contains("Evidence #73 at 16")&&observed.contains("dirty")&&observed.contains("last ordinary check passed (older, turn 1, finished)")&&observed.contains("not verified at observation"));
        assert!(!observed.contains("FULL_")&&!observed.contains("EXACT_"));
    }

    #[test]
    fn only_background_or_unfocused_completions_notify_once() {
        for (background, focused, expected) in [(true,true,1), (false,false,1), (false,true,0)] {
            let (tx, rx) = channel();
            let mut state = WorkspaceRuntime {
                workspace: Some(PathBuf::from("alpha")), updates: Some(rx), ..Default::default()
            };
            for event in [Event::TurnStarted { turn_id: 1, prompt: "test".into() },
                Event::TurnCompleted { turn_id: 1 }, Event::TurnCompleted { turn_id: 1 },
                Event::TurnStarted { turn_id: 2, prompt: "stop".into() },
                Event::TurnCancelled { turn_id: 2 }] {
                tx.send(agent::Update::Event(event)).unwrap();
            }
            let mut notices = Vec::new();
            drain_runtime(&mut state, background, focused, &mut notices);
            assert_eq!(notices.len(), expected);
            if expected > 0 { assert_eq!(notices[0].1, "Finished"); }
        }
    }

    #[test]
    fn embedded_shell_document_inlines_css_and_js() {
        let doc = shell_document();
        assert!(doc.contains("id=\"sidebar\""));
        assert!(doc.contains("id=\"sidebar-divider\""));
        assert!(doc.contains("id=\"btn-sidebar-collapse\""));
        assert!(doc.contains("id=\"sidebar-strip-toggle\""));
        assert!(doc.contains("id=\"config-pill\""));
        assert!(doc.contains("id=\"review-view\""));
        assert!(doc.contains("id=\"files-view\""));
        assert!(doc.contains("id=\"plan-bar\""));
        assert!(doc.contains("id=\"terminal-drawer\""));
        assert!(doc.contains("id=\"settings-modal\""));
        assert!(doc.contains("id=\"milestone-pill\""));
        assert!(doc.contains("id=\"milestones-section\""));
        assert!(doc.contains("id=\"milestones-list\""));
        assert!(doc.contains("renderMilestones"));
        assert!(doc.contains("window.piApp"));
        assert!(!doc.contains("/*__STYLES__*/"));
        assert!(!doc.contains("/*__SCRIPT__*/"));
    }
}
