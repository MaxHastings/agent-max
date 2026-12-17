//! Delivery is optional. Sidebar and Dock state never depend on OS permission.
use block2::{DynBlock, RcBlock};
use objc2::{
    class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
    ClassType,
};
use objc2_app_kit::NSApplication;
use objc2_foundation::{MainThreadMarker, NSBundle, NSObject, NSObjectProtocol, NSString};
use std::{path::Path, process::Command, sync::OnceLock};

#[link(name = "UserNotifications", kind = "framework")]
extern "C" {}

define_class!(
    #[unsafe(super = NSObject)]
    struct AgentMaxPresenter;
    unsafe impl NSObjectProtocol for AgentMaxPresenter {}
    impl AgentMaxPresenter {
        // A background workspace can need attention even with the window focused.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(&self, _center:&AnyObject, _notification:&AnyObject, completion:&DynBlock<dyn Fn(usize)>) {
            completion.call(((1<<3)|(1<<4),)); // list and banner, no sound
        }
    }
);

thread_local! {
    // UNUserNotificationCenter holds a weak delegate.
    static PRESENTER:Retained<AgentMaxPresenter>=unsafe{msg_send![AgentMaxPresenter::class(),new]};
}

fn signed_bundle(exe: &Path) -> bool {
    let Some(app) = exe.ancestors().nth(3) else {
        return false;
    };
    app.extension().is_some_and(|ext| ext == "app")
        && exe.parent() == Some(app.join("Contents/MacOS").as_path())
        && Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(app)
            .output()
            .is_ok_and(|r| r.status.success())
}

pub fn clear(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm)
        .dockTile()
        .setBadgeLabel(None);
}

fn make_request(workspace: &str, body: &str) -> Retained<AnyObject> {
    // Create an immediate, silent request with no prompt or file contents.
    unsafe {
        let content: Retained<AnyObject> = msg_send![class!(UNMutableNotificationContent), new];
        let _: () = msg_send![&*content,setTitle:&*NSString::from_str(workspace)];
        let _: () = msg_send![&*content,setBody:&*NSString::from_str(body)];
        let uuid: Retained<AnyObject> = msg_send![class!(NSUUID), UUID];
        let identifier: Retained<NSString> = msg_send![&*uuid, UUIDString];
        let request: Retained<AnyObject> = msg_send![class!(UNNotificationRequest),requestWithIdentifier:&*identifier, content:&*content, trigger:Option::<&AnyObject>::None];
        request
    }
}

#[test]
fn builds_immediate_silent_notification() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let request = make_request("Workspace", "Decision needed");
        let content: Retained<AnyObject> = msg_send![&*request, content];
        let title: Retained<NSString> = msg_send![&*content, title];
        let sound: Option<Retained<AnyObject>> = msg_send![&*content, sound];
        let trigger: Option<Retained<AnyObject>> = msg_send![&*request, trigger];
        assert_eq!(title.to_string(), "Workspace");
        assert!(sound.is_none() && trigger.is_none());
    });
}

pub fn notify(mtm: MainThreadMarker, root: &Path, notice: &str) {
    let workspace = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let smoke = std::env::var_os("AGENT_MAX_SMOKE").is_some();
    if smoke {
        println!("Notification: {workspace} {notice}");
    }
    NSApplication::sharedApplication(mtm)
        .dockTile()
        .setBadgeLabel(Some(&NSString::from_str("•")));
    static SIGNED: OnceLock<bool> = OnceLock::new();
    if !*SIGNED.get_or_init(|| {
        NSBundle::mainBundle().bundleIdentifier().is_some()
            && std::env::current_exe().is_ok_and(|p| signed_bundle(&p))
    }) {
        if smoke {
            println!("Dock fallback");
        }
        return;
    }
    if smoke && std::env::var_os("AGENT_MAX_SMOKE_NOTIFY").is_none() {
        return;
    }
    let body = match notice {
        "Decision" => "Decision needed",
        "Failed" => "Turn failed",
        _ => "Turn finished",
    };
    // The system copies this completion and may call it off the main thread.
    // Only owned strings cross that boundary. All AppKit operations stay above.
    unsafe {
        let center: Retained<AnyObject> =
            msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
        PRESENTER.with(|p| {
            let _: () = msg_send![&*center,setDelegate:&**p];
        });
        let callback = RcBlock::new(move |granted: Bool, error: *mut AnyObject| {
            if !granted.as_bool() {
                if smoke {
                    if error.is_null() {
                        println!("Dock fallback (permission unavailable)");
                    } else {
                        let message: Retained<NSString> = msg_send![&*error, localizedDescription];
                        println!("Dock fallback ({message})");
                    }
                }
                return;
            }
            let request = make_request(&workspace, body);
            let center: Retained<AnyObject> =
                msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            let done = RcBlock::new(move |error: *mut AnyObject| {
                if !error.is_null() {
                    eprintln!("Notification unavailable. Dock badge retained.");
                } else if smoke {
                    println!("Notification accepted");
                }
            });
            let _: () =
                msg_send![&*center,addNotificationRequest:&*request, withCompletionHandler:&*done];
        });
        let _: () = msg_send![&*center,requestAuthorizationWithOptions:4usize, completionHandler:&*callback];
        if smoke {
            println!("UserNotifications requested");
        }
    }
}

#[test]
fn unbundled_binary_and_unsigned_bundle_use_dock() {
    assert!(!signed_bundle(Path::new("/tmp/target/debug/gui")));
    assert!(!signed_bundle(Path::new(
        "/tmp/missing-unsigned.app/Contents/MacOS/gui"
    )));
}
