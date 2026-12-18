//! Build a verified candidate while the current workbench stays alive, then use the
//! separate deterministic updater only after the operator explicitly requests restart.
use super::*;
use agent_max_updater::{
    handoff_dir, tree_digest, verify_bundle, write_marker, Request as UpdateRequest,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    process::{Child, Stdio},
};

#[derive(Debug, Clone)]
struct Candidate {
    bundle: PathBuf,
    target: PathBuf,
    digest: String,
    target_digest: String,
    source: Option<(PathBuf, protocol::revision::Revision)>,
}
#[derive(Default)]
pub(super) struct Control {
    build: Option<Receiver<Result<Candidate, String>>>,
    candidate: Option<Candidate>,
    helper: Option<(Child, PathBuf, String)>,
    draining: bool,
    message: String,
    smoke_started: bool,
    startup: Option<Startup>,
}
#[derive(Debug)]
struct Startup {
    dir: PathBuf,
    token: String,
    session: String,
    workspace: PathBuf,
    rollback: bool,
    requested: bool,
    drafts_sent: bool,
    profile_snapshot: Value,
    drafts: Value,
}
fn target_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or("No installed bundle")?;
    verify_bundle(root)
        .map_err(|_| "Self-update is only available from a signed Agent Max.app bundle.")?;
    root.canonicalize().map_err(|e| e.to_string())
}
fn verify_candidate(
    bundle: PathBuf,
    source: Option<(PathBuf, protocol::revision::Revision)>,
) -> Result<Candidate, String> {
    let bundle = bundle.canonicalize().map_err(|e| e.to_string())?;
    let target = target_bundle()?;
    if bundle == target || bundle.starts_with(&target) || target.starts_with(&bundle) {
        return Err("Candidate must be separate from the running app.".into());
    }
    verify_bundle(&bundle).map_err(|e| e.to_string())?;
    let digest = tree_digest(&bundle).map_err(|e| e.to_string())?;
    let target_digest = tree_digest(&target).map_err(|e| e.to_string())?;
    Ok(Candidate {
        bundle,
        target,
        digest,
        target_digest,
        source,
    })
}
fn run_logged(
    program: &Path,
    args: &[&str],
    root: &Path,
    log: &mut fs::File,
    env_path: &str,
    package_dir: &Path,
) -> Result<(), String> {
    writeln!(log, "\n$ {} {}", program.display(), args.join(" ")).map_err(|e| e.to_string())?;
    let status = Command::new(program)
        .args(args)
        .current_dir(root)
        .env("PATH", env_path)
        .env("AGENT_MAX_PACKAGE_DIR", package_dir)
        .env_remove("AGENT_CORE_BIN")
        .env_remove("AGENT_MAX_SMOKE")
        .env_remove("AGENT_MAX_UPDATE_TOKEN")
        .env_remove("AGENT_MAX_UPDATE_READY_PATH")
        .env_remove("AGENT_MAX_UPDATE_HANDOFF_PATH")
        .env_remove("AGENT_MAX_ROLLBACK_STATE_PATH")
        .env_remove("AGENT_MAX_UPDATE_SMOKE_CANDIDATE")
        .env_remove("AGENT_MAX_UPDATE_SMOKE_FAIL")
        .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .stderr(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} failed ({status}). See the build log.",
            program.display()
        ))
    }
}
pub(super) fn prepare(delegate: &AppDelegate, source: &Path) -> String {
    if !protocol::desk::is_agent_max_workspace(source) {
        return "Not prepared: only the known Agent Max source workspace may update this app."
            .into();
    }
    if target_bundle().is_err() {
        return "Not prepared: launch the installed Agent Max.app to self-update.".into();
    }
    let Some(revision) = protocol::revision::capture(source) else {
        return "Not prepared: source revision unavailable.".into();
    };
    let mut update = delegate.ivars().self_update.borrow_mut();
    if update.build.is_some() || update.helper.is_some() {
        return "An update is already in progress.".into();
    }
    let Some(profile) = protocol::desk::root() else {
        return "Desk profile unavailable.".into();
    };
    let path = source.to_owned();
    let (tx, rx) = channel();
    update.build = Some(rx);
    update.candidate = None;
    update.message = "Building and checking a separate candidate…".into();
    std::thread::spawn(move || {
        let result = (|| {
            let build_dir = profile.join("update-builds");
            fs::create_dir_all(&build_dir).map_err(|e| e.to_string())?;
            let stamp = protocol::evidence::timestamp();
            // Packaging never writes the running app or another candidate.
            let package_dir = path
                .join("target/update-candidates")
                .join(stamp.to_string());
            fs::create_dir_all(&package_dir).map_err(|e| e.to_string())?;
            let log_path = build_dir.join(format!("{stamp}.log"));
            let mut log = fs::File::create_new(&log_path).map_err(|e| e.to_string())?;
            let home = std::env::var("HOME").unwrap_or_default();
            let env_path = format!(
                "{home}/.cargo/bin:/opt/homebrew/bin:{}",
                std::env::var("PATH").unwrap_or_default()
            );
            for args in [
                vec!["build", "-p", "agent-core"],
                vec!["test", "--workspace"],
                vec![
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
                vec!["build", "--release"],
            ] {
                run_logged(
                    Path::new("cargo"),
                    &args,
                    &path,
                    &mut log,
                    &env_path,
                    &package_dir,
                )
                .map_err(|e| format!("{e} {}", log_path.display()))?;
            }
            run_logged(
                Path::new("python3"),
                &["scripts/smoke-macos.py"],
                &path,
                &mut log,
                &env_path,
                &package_dir,
            )
            .map_err(|e| format!("{e} {}", log_path.display()))?;
            run_logged(
                Path::new("/bin/bash"),
                &["scripts/bundle-macos.sh"],
                &path,
                &mut log,
                &env_path,
                &package_dir,
            )
            .map_err(|e| format!("{e} {}", log_path.display()))?;
            run_logged(
                Path::new("python3"),
                &["scripts/smoke-macos.py", "--bundle"],
                &path,
                &mut log,
                &env_path,
                &package_dir,
            )
            .map_err(|e| format!("{e} {}", log_path.display()))?;
            run_logged(
                Path::new("python3"),
                &["scripts/smoke-update.py"],
                &path,
                &mut log,
                &env_path,
                &package_dir,
            )
            .map_err(|e| format!("{e} {}", log_path.display()))?;
            run_logged(Path::new("python3"), &["scripts/smoke-first-launch.py"], &path, &mut log, &env_path, &package_dir)
                .map_err(|e| format!("{e} {}",log_path.display()))?;
            run_logged(Path::new("python3"), &["scripts/smoke-workspace-create.py"], &path, &mut log, &env_path, &package_dir)
                .map_err(|e| format!("{e} {}",log_path.display()))?;
            run_logged(
                Path::new("python3"),
                &["scripts/smoke-updater-helper.py"],
                &path,
                &mut log,
                &env_path,
                &package_dir,
            )
            .map_err(|e| format!("{e} {}", log_path.display()))?;
            if protocol::revision::capture(&path).as_ref() != Some(&revision) {
                return Err("Source changed while verifying; prepare a new candidate.".into());
            }
            verify_candidate(package_dir.join("Agent Max.app"), Some((path, revision)))
        })();
        let _ = tx.send(result);
    });
    "Candidate build started. The running app remains untouched; installation requires your approval.".into()
}
fn profile_snapshot(profile: &Path) -> Value {
    // Exact local policy and review bytes are compared before candidate health.
    json!({"policy":fs::read_to_string(profile.join("policy.json")).ok(),
        "review":fs::read_to_string(profile.join("review.json")).ok()})
}
fn active_workers(delegate: &AppDelegate) -> Result<Vec<u32>, String> {
    let active = delegate.ivars().state.borrow();
    let background = delegate.ivars().background.borrow();
    let mut pids = Vec::new();
    for r in std::iter::once(&*active).chain(background.values()) {
        if r.streaming_turn.is_some()
            || r.dispatch_pending
            || r.new_thread_pending
            || r.auto.active
            || r.terminal_status == "running"
        {
            return Err("Let active tasks finish, pause Auto and exit active terminals before restarting. No in-flight action will be interrupted.".into());
        }
        if let Some(worker) = &r.agent {
            pids.push(worker.pid());
        }
    }
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}
pub(super) fn install(delegate: &AppDelegate, drafts: &Value) {
    let ivars = delegate.ivars();
    let mut update = ivars.self_update.borrow_mut();
    if update.helper.is_some() || update.draining {
        return;
    }
    let Some(candidate) = update.candidate.clone() else {
        return;
    };
    let result = (|| {
        let workers = active_workers(delegate)?;
        if candidate
            .source
            .as_ref()
            .is_some_and(|(path, rev)| protocol::revision::capture(path).as_ref() != Some(rev))
        {
            return Err("Source changed since the candidate passed. Prepare it again.".into());
        }
        let state = ivars.state.borrow();
        let Some(workspace) = state
            .workspace
            .clone()
            .filter(|p| protocol::desk::is_desk(p))
        else {
            return Err("Apply an update from Desk.".into());
        };
        let session = state
            .active_session
            .clone()
            .ok_or("Desk conversation is not ready.")?;
        let profile = workspace.canonicalize().map_err(|e| e.to_string())?;
        let token = Command::new("/usr/bin/uuidgen")
            .output()
            .map_err(|e| e.to_string())?;
        let token = String::from_utf8_lossy(&token.stdout)
            .trim()
            .replace('-', "");
        let parent = profile.join("update");
        fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let dir = handoff_dir(&profile, &token).map_err(|e| e.to_string())?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let handoff = json!({"session":session,"workspace":workspace,"profile_snapshot":profile_snapshot(&profile),"drafts":drafts});
        write_marker(
            &dir.join("state.json"),
            &serde_json::to_vec(&handoff).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let request = UpdateRequest {
            target_bundle: candidate.target.clone(),
            candidate_bundle: candidate.bundle,
            old_gui_pid: std::process::id(),
            worker_pids: workers,
            candidate_tree_sha256: candidate.digest,
            target_tree_sha256: candidate.target_digest,
            profile_root: profile,
            workspace_path: Some(workspace),
            token: token.clone(),
        };
        let request_path = dir.join("request.json");
        write_marker(
            &request_path,
            &serde_json::to_vec(&request).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let helper = candidate.target.join("Contents/MacOS/agent-max-updater");
        let log = fs::File::create_new(dir.join("helper.log")).map_err(|e| e.to_string())?;
        let child = Command::new(helper)
            .arg(&request_path)
            .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(log))
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((child, dir, token))
    })();
    match result {
        Ok(helper) => {
            update.helper = Some(helper);
            update.message = "Preparing update handoff. Keep Agent Max open.".into();
        }
        Err(e) => update.message = e,
    }
}
/// Called before the ordinary workspace launch. Handoff cannot select a path
/// outside our own Desk profile or silently import any new authorization.
pub(super) fn startup_workspace(delegate: &AppDelegate) -> Option<PathBuf> {
    let token_env = std::env::var("AGENT_MAX_UPDATE_TOKEN").ok();
    let rollback_path = std::env::var_os("AGENT_MAX_ROLLBACK_STATE_PATH").map(PathBuf::from);
    if token_env.is_none() && rollback_path.is_none() {
        return None;
    }
    let rollback = token_env.is_none();
    let result = (|| {
        let profile = protocol::desk::root()?.canonicalize().ok()?;
        let token = token_env.clone().or_else(|| {
            rollback_path
                .as_ref()?
                .parent()?
                .file_name()?
                .to_str()
                .map(str::to_owned)
        })?;
        let dir = handoff_dir(&profile, &token).ok()?;
        if rollback {
            if rollback_path.as_ref() != Some(&dir.join("state.json")) {
                return None;
            }
        } else if std::env::var_os("AGENT_MAX_UPDATE_HANDOFF_PATH")? != dir.join("request.json")
            || std::env::var_os("AGENT_MAX_UPDATE_READY_PATH")? != dir.join("ready")
        {
            return None;
        }
        let state: Value = serde_json::from_slice(&fs::read(dir.join("state.json")).ok()?).ok()?;
        let workspace = PathBuf::from(state["workspace"].as_str()?)
            .canonicalize()
            .ok()?;
        let session = state["session"].as_str()?.to_owned();
        if workspace != profile
            || !session::list_sessions(&workspace).contains(&session)
            || profile_snapshot(&profile) != state["profile_snapshot"]
        {
            return None;
        }
        Some(Startup {
            dir,
            token,
            session,
            workspace,
            rollback,
            requested: false,
            drafts_sent: false,
            profile_snapshot: state["profile_snapshot"].clone(),
            drafts: state["drafts"].clone(),
        })
    })();
    let Some(startup) = result else {
        eprintln!("Update handoff profile validation failed");
        std::process::exit(78);
    };
    let workspace = startup.workspace.clone();
    delegate.ivars().self_update.borrow_mut().startup = Some(startup);
    Some(workspace)
}
pub(super) fn selected_session(delegate: &AppDelegate, root: &Path) -> Option<String> {
    if !protocol::desk::is_desk(root) {
        return None;
    }
    delegate
        .ivars()
        .self_update
        .borrow()
        .startup
        .as_ref()
        .map(|s| s.session.clone())
        .or_else(|| fs::read_to_string(root.join("last-session")).ok())
        .filter(|id| session::list_sessions(root).contains(id))
}
pub(super) fn draft_ack(delegate: &AppDelegate, value: &Value) -> bool {
    delegate
        .ivars()
        .self_update
        .borrow()
        .startup
        .as_ref()
        .is_some_and(|s| {
            value["text"].as_str() == Some(s.drafts["text"].as_str().unwrap_or(""))
                && value["images"].as_u64()
                    == Some(s.drafts["images"].as_array().map_or(0, |a| a.len()) as u64)
        })
}
pub(super) fn blocked(delegate: &AppDelegate) -> bool {
    let update = delegate.ivars().self_update.borrow();
    update.helper.is_some() || update.draining || update.startup.is_some()
}
pub(super) fn payload(delegate: &AppDelegate) -> Value {
    let update = delegate.ivars().self_update.borrow();
    json!({"message":update.message,"ready":update.candidate.is_some()&&update.helper.is_none()&&!update.draining,"building":update.build.is_some(),"handoff":update.helper.is_some()||update.draining})
}
pub(super) fn tick(delegate: &AppDelegate) -> bool {
    let ivars = delegate.ivars();
    let mut update = ivars.self_update.borrow_mut();
    let mut dirty = false;
    if let Some(startup) = update.startup.as_mut() {
        let state = ivars.state.borrow();
        if state.web_loaded && state.config_received {
            if !startup.requested {
                if let Some(agent) = &state.agent {
                    agent.open_session(&startup.session);
                    startup.requested = true;
                }
            }
            if startup.requested
                && state.session_ack.as_deref() == Some(startup.session.as_str())
                && state.active_session.as_deref() == Some(startup.session.as_str())
                && state.agent.is_some()
            {
                if profile_snapshot(&startup.workspace) != startup.profile_snapshot {
                    eprintln!("Desk profile changed before health check");
                    std::process::exit(79);
                }
                if !startup.rollback
                    && std::env::var_os("AGENT_MAX_UPDATE_SMOKE_FAIL").is_some()
                    && std::env::var_os("AGENT_MAX_UPDATE_SMOKE_CANDIDATE").is_some()
                {
                    std::process::exit(80);
                }
                if !startup.drafts_sent {
                    if let Ok(data) = fs::read(startup.dir.join("state.json")) {
                        if let Ok(state) = serde_json::from_slice::<Value>(&data) {
                            evaluate(
                                delegate,
                                &format!("window.piApp.restoreUpdateDrafts({})", state["drafts"]),
                            );
                            startup.drafts_sent = true;
                        }
                    }
                    return false;
                }
                if !state.update_drafts_restored {
                    return false;
                }
                if startup.rollback {
                    let _ = write_marker(
                        &startup.dir.join("rollback-restored"),
                        startup.token.as_bytes(),
                    );
                    update.message="Candidate did not start safely; previous Agent Max and Desk conversation restored.".into();
                } else {
                    if write_marker(&startup.dir.join("ready"), startup.token.as_bytes()).is_err() {
                        std::process::exit(81);
                    }
                    update.message = "Updated. Desk conversation and permissions restored.".into();
                }
                update.startup = None;
                dirty = true;
            }
        }
    }
    if let Some(rx) = update.build.as_ref() {
        match rx.try_recv() {
            Ok(Ok(candidate)) => {
                update.candidate = Some(candidate);
                update.build = None;
                update.message =
                    "Verified candidate ready. Install and restart when you're ready.".into();
                dirty = true;
            }
            Ok(Err(e)) => {
                update.build = None;
                update.message = format!("Candidate not installed: {e}");
                dirty = true;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                update.build = None;
                update.message = "Candidate build interrupted.".into();
                dirty = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    if let Some((child, dir, token)) = update.helper.as_mut() {
        if fs::read_to_string(dir.join("armed")).ok().as_deref() == Some(token) {
            update.draining = true;
            update.message = "Closing idle workers before verified restart…".into();
            let current = ivars.state.borrow();
            let background = ivars.background.borrow();
            for r in std::iter::once(&*current).chain(background.values()) {
                if let Some(agent) = &r.agent {
                    agent.shutdown();
                }
            }
            drop(background);
            drop(current);
            // Helper verifies actual process exit, even if the GUI termination path fails.
            NSApplication::sharedApplication(delegate.mtm()).terminate(None);
            return true;
        }
        if let Ok(Some(status)) = child.try_wait() {
            update.helper = None;
            update.message =
                format!("Update preflight declined ({status}). The running app was not replaced.");
            dirty = true;
        }
    }
    // Test-only entry point exercises the real signed bundle/handoff, never a
    // fake ready marker. A private test home and separate target are mandatory.
    if !update.smoke_started
        && update.startup.is_none()
        && std::env::var_os("AGENT_MAX_UPDATE_TOKEN").is_none()
    {
        if let Some(path) = std::env::var_os("AGENT_MAX_UPDATE_SMOKE_CANDIDATE") {
            let root = protocol::desk::root();
            let ready = ivars.state.borrow().web_loaded
                && ivars.state.borrow().active_session.is_some()
                && ivars.state.borrow().config_received;
            if let (true, Some(root)) = (ready, root) {
                if !root.join("smoke-update-started").exists()
                    && root.starts_with("/private/var/folders")
                {
                    update.smoke_started = true;
                    if fs::write(root.join("smoke-update-started"), "started").is_ok() {
                        if let Ok(candidate) = verify_candidate(PathBuf::from(path), None) {
                            update.candidate = Some(candidate);
                            drop(update);
                            install(delegate, &json!({"text":"unsent smoke draft","images":[]}));
                            return true;
                        }
                    }
                }
            }
        }
    }
    dirty
}
