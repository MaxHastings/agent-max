#![allow(clippy::zombie_processes)] // The fixture intentionally exits while its handoff helper continues.

use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};
fn main() {
    let args: Vec<_> = env::args_os().collect();
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let exe = env::current_exe().unwrap();
    let mode = fs::read_to_string(
        exe.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("Resources/mode"),
    )
    .unwrap();
    if args.len() > 1 && args[1] == "--worker" {
        while !home.join("worker-exit").exists() {
            sleep(Duration::from_millis(20));
        }
        return;
    }
    if args.len() == 4 && args[1] == "--approve" {
        let request = PathBuf::from(&args[2]);
        let mut worker = Command::new(exe.parent().unwrap().join("agent-core"))
            .arg("--worker")
            .spawn()
            .unwrap();
        fs::write(home.join("worker-pid"), worker.id().to_string()).unwrap();
        while !request.exists() {
            sleep(Duration::from_millis(20));
        }
        let mut helper = Command::new(&args[3])
            .arg(&request)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        while !request.parent().unwrap().join("armed").exists() {
            if let Some(s) = helper.try_wait().unwrap() {
                fs::write(home.join("rejected"), s.to_string()).unwrap();
                fs::write(home.join("worker-exit"), "").unwrap();
                worker.wait().unwrap();
                return;
            }
            sleep(Duration::from_millis(20));
        }
        // Simulate a durable checkpoint before either process exits.
        fs::write(home.join("checkpoint"), "durable handoff").unwrap();
        fs::write(home.join("worker-exit"), "").unwrap();
        worker.wait().unwrap();
        return;
    }
    if let Ok(token) = env::var("AGENT_MAX_UPDATE_TOKEN") {
        assert!(env::var_os("AGENT_MAX_ROLLBACK_STATE_PATH").is_none());
        assert_eq!(
            fs::read_to_string(home.join(".pi/desk/sessions/history.jsonl")).unwrap(),
            "persisted conversation\n"
        );
        if mode == "bad" {
            std::process::exit(47);
        }
        let ready = PathBuf::from(env::var_os("AGENT_MAX_UPDATE_READY_PATH").unwrap());
        let tmp = ready.with_extension("candidate-temp");
        fs::write(&tmp, token).unwrap();
        fs::rename(tmp, ready).unwrap();
        fs::write(home.join("new-launched"), mode).unwrap();
    } else {
        let state = PathBuf::from(env::var_os("AGENT_MAX_ROLLBACK_STATE_PATH").unwrap());
        assert_eq!(
            fs::read_to_string(&state).unwrap(),
            "isolated session and draft"
        );
        assert!(env::var_os("AGENT_MAX_UPDATE_TOKEN").is_none());
        fs::write(home.join("rollback-launched"), mode).unwrap();
    }
    while !home.join("release").exists() {
        sleep(Duration::from_millis(20));
    }
}
