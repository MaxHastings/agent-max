use agent_max_updater::{
    handoff_dir, tree_digest, verify_bundle, write_marker, Request, EXECUTABLE, WORKER,
};
use serde_json::json;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const EXIT_TIMEOUT: Duration = Duration::from_secs(90);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(100);

extern "C" {
    fn getppid() -> i32;
    fn geteuid() -> u32;
    fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    fn renameatx_np(
        fromfd: i32,
        from: *const std::ffi::c_char,
        tofd: i32,
        to: *const std::ffi::c_char,
        flags: u32,
    ) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}
fn problem(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn ensure(ok: bool, message: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(problem(message))
    }
}
fn pid_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    let mut buf = [0u8; 4096];
    // SAFETY: proc_pidpath writes at most the provided buffer size.
    let n = unsafe { proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    let len = buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(n as usize)
        .min(buf.len());
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(buf[..len].to_vec()));
    path.canonicalize().ok().or(Some(path))
}
fn processes() -> io::Result<Vec<u32>> {
    let output = Command::new("/bin/ps").args(["-axo", "pid="]).output()?;
    ensure(output.status.success(), "could not enumerate processes")?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect())
}
fn matching(bundle: &Path) -> io::Result<Vec<u32>> {
    let gui = bundle.join(EXECUTABLE);
    let worker = bundle.join(WORKER);
    Ok(processes()?
        .into_iter()
        .filter(|&p| pid_path(p).is_some_and(|x| x == gui || x == worker))
        .collect())
}
fn regular_owned(path: &Path, directory: bool) -> io::Result<()> {
    let md = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no arguments or memory effects.
    ensure(
        md.uid() == unsafe { geteuid() } && md.mode() & 0o022 == 0,
        "handoff path must be owned and not writable by group/other",
    )?;
    ensure(
        if directory { md.is_dir() } else { md.is_file() },
        "handoff path has wrong type",
    )
}
fn real_directory(path: &Path) -> io::Result<PathBuf> {
    ensure(
        fs::symlink_metadata(path)?.is_dir(),
        "expected nonsymlink directory",
    )?;
    path.canonicalize()
}
fn check_digest(path: &Path, digest: &str) -> io::Result<()> {
    ensure(
        tree_digest(path)? == digest,
        "bundle identity changed after approval",
    )
}
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let md = fs::symlink_metadata(from)?;
    if md.is_dir() {
        fs::create_dir(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        fs::set_permissions(to, md.permissions())?;
        File::open(to)?.sync_all()?;
    } else if md.is_file() {
        fs::copy(from, to)?;
        File::open(to)?.sync_all()?;
    } else {
        return Err(problem("cannot stage symlink or special file"));
    }
    Ok(())
}
/// Atomic directory exchange (macOS renameatx_np with RENAME_SWAP).
/// Same-volume stage makes interruption unable to leave target absent.
fn swap(left: &Path, right: &Path) -> io::Result<()> {
    let a = CString::new(left.as_os_str().as_bytes()).map_err(|_| problem("invalid path"))?;
    let b = CString::new(right.as_os_str().as_bytes()).map_err(|_| problem("invalid path"))?;
    // SAFETY: C strings are valid and NUL-terminated, AT_FDCWD=-2, RENAME_SWAP=2 on Darwin.
    let code = unsafe { renameatx_np(-2, a.as_ptr(), -2, b.as_ptr(), 2) };
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
fn receipt(dir: &Path, status: &str, detail: &str, backup: Option<&Path>) -> io::Result<()> {
    let data = serde_json::to_vec_pretty(
        &json!({"status":status,"detail":detail,"backup_bundle":backup}),
    )?;
    write_marker(&dir.join("receipt.json"), &data)
}
fn launch(
    target: &Path,
    workspace: Option<&Path>,
    update: Option<(&Request, &Path)>,
    rollback_state: Option<&Path>,
) -> io::Result<Child> {
    let mut command = Command::new(target.join(EXECUTABLE));
    if let Some(work) = workspace {
        command.current_dir(work);
    }
    // Do not inherit smoke/debug/test/update environment from an older application launch.
    command
        .env_remove("AGENT_MAX_UPDATE_TOKEN")
        .env_remove("AGENT_MAX_UPDATE_READY_PATH")
        .env_remove("AGENT_MAX_UPDATE_HANDOFF_PATH")
        .env_remove("AGENT_MAX_ROLLBACK_STATE_PATH");
    if let Some(path) = rollback_state {
        command.env("AGENT_MAX_ROLLBACK_STATE_PATH", path);
    }
    if let Some((request, dir)) = update {
        command
            .env("AGENT_MAX_UPDATE_TOKEN", &request.token)
            .env("AGENT_MAX_UPDATE_READY_PATH", dir.join("ready"))
            .env("AGENT_MAX_UPDATE_HANDOFF_PATH", dir.join("request.json"));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}
fn wait_ready(child: &mut Child, ready: &Path, token: &str) -> io::Result<()> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(problem(format!("candidate exited: {status}")));
        }
        if fs::symlink_metadata(ready).is_ok() {
            regular_owned(ready, false)?;
            ensure(
                fs::read_to_string(ready)? == token,
                "invalid readiness token",
            )?;
            // A readiness marker from a process that died immediately is not a pass.
            std::thread::sleep(POLL);
            ensure(
                child.try_wait()?.is_none(),
                "candidate died after readiness",
            )?;
            return Ok(());
        }
        if start.elapsed() >= HEALTH_TIMEOUT {
            return Err(problem("candidate readiness timed out"));
        }
        std::thread::sleep(POLL);
    }
}
fn stop_failed_candidate(child: &mut Child, target: &Path) -> io::Result<()> {
    // Only stop the candidate GUI we spawned, plus exact agent-core executable paths in this bundle.
    // There were no matching processes before we launched it. No arbitrary PIDs are killed.
    let worker = target.join(WORKER);
    for pid in matching(target)? {
        if pid_path(pid).as_deref() == Some(worker.as_path()) {
            // SAFETY: positive PID validated against exact candidate worker executable.
            unsafe {
                kill(pid as i32, 15);
            }
        }
    }
    if child.try_wait()?.is_none() {
        child.kill()?;
        child.wait()?;
    }
    let start = Instant::now();
    loop {
        let matching = matching(target)?;
        if matching.is_empty() {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(problem("candidate workers did not exit; rollback blocked"));
        }
        std::thread::sleep(POLL);
    }
}
fn run(request_path: &Path) -> io::Result<()> {
    regular_owned(request_path, false)?;
    let request: Request = serde_json::from_slice(&fs::read(request_path)?)?;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| problem("HOME missing"))?)
        .canonicalize()?;
    let profile = real_directory(&request.profile_root)?;
    ensure(
        profile == home.join(".pi/desk").canonicalize()?,
        "profile is not this user's Desk",
    )?;
    let dir = handoff_dir(&profile, &request.token)?;
    regular_owned(&profile, true)?;
    regular_owned(&profile.join("update"), true)?;
    regular_owned(&dir, true)?;
    ensure(
        request_path.canonicalize()? == dir.join("request.json"),
        "handoff request is outside private update directory",
    )?;
    for name in ["armed", "ready", "receipt.json", "swapped"] {
        ensure(
            fs::symlink_metadata(dir.join(name)).is_err(),
            "update token has already been used",
        )?;
    }
    let target = real_directory(&request.target_bundle)?;
    let candidate = real_directory(&request.candidate_bundle)?;
    ensure(
        !target.starts_with(&candidate) && !candidate.starts_with(&target),
        "candidate and target overlap",
    )?;
    ensure(
        !candidate.starts_with(&profile) && !target.starts_with(&profile),
        "bundle overlaps Desk profile",
    )?;
    // Protect approval boundary: helper must have actually been launched by the exact live target GUI.
    // GUI waits until `armed` is written before shutting down.
    // SAFETY: getppid has no arguments.
    ensure(
        unsafe { getppid() } as u32 == request.old_gui_pid,
        "updater was not launched by approving GUI",
    )?;
    ensure(
        pid_path(request.old_gui_pid).as_deref() == Some(target.join(EXECUTABLE).as_path()),
        "old GUI PID identity mismatch",
    )?;
    let expected_workers: HashSet<_> = request.worker_pids.iter().copied().collect();
    ensure(
        expected_workers.len() == request.worker_pids.len(),
        "duplicate worker identity",
    )?;
    for pid in &expected_workers {
        ensure(
            pid_path(*pid).as_deref() == Some(target.join(WORKER).as_path()),
            "worker PID identity mismatch",
        )?;
    }
    for pid in matching(&target)? {
        ensure(
            pid == request.old_gui_pid || expected_workers.contains(&pid),
            "unlisted active target process",
        )?;
    }
    verify_bundle(&target)?;
    verify_bundle(&candidate)?;
    check_digest(&target, &request.target_tree_sha256)?;
    check_digest(&candidate, &request.candidate_tree_sha256)?;
    let workspace = request
        .workspace_path
        .as_deref()
        .map(real_directory)
        .transpose()?;
    let parent = target
        .parent()
        .ok_or_else(|| problem("target parent missing"))?;
    // Unique private staging parent next to installed app, never inside candidate or user profile.
    let stage_dir = parent.join(format!(".agent-max-rollback-{}", request.token));
    DirBuilder::new().mode(0o700).create(&stage_dir)?;
    let stage = stage_dir.join("Agent Max.app");
    copy_tree(&candidate, &stage)?;
    verify_bundle(&stage)?;
    check_digest(&stage, &request.candidate_tree_sha256)?;
    write_marker(&dir.join("armed"), request.token.as_bytes())?;
    let start = Instant::now();
    loop {
        if matching(&target)?.is_empty() {
            break;
        }
        if start.elapsed() > EXIT_TIMEOUT {
            receipt(
                &dir,
                "not_installed",
                "previous GUI/workers still running",
                Some(&stage),
            )?;
            return Err(problem("previous GUI/workers did not drain"));
        }
        std::thread::sleep(POLL);
    }
    // Recheck both identities immediately before atomic exchange. Old app is untouched on failure.
    check_digest(&target, &request.target_tree_sha256)?;
    check_digest(&stage, &request.candidate_tree_sha256)?;
    ensure(
        matching(&target)?.is_empty(),
        "old GUI/workers restarted during update",
    )?;
    swap(&target, &stage)?;
    // At this point target is NEW and stage is the exact known-good OLD bundle.
    // Syncing the parent directory makes the exchange durable before launching.
    let install = (|| -> io::Result<()> {
        File::open(parent)?.sync_all()?;
        File::open(&stage_dir)?.sync_all()?;
        write_marker(&dir.join("swapped"), request.token.as_bytes())?;
        check_digest(&target, &request.candidate_tree_sha256)?;
        check_digest(&stage, &request.target_tree_sha256)?;
        let mut child = launch(&target, workspace.as_deref(), Some((&request, &dir)), None)?;
        if let Err(error) = wait_ready(&mut child, &dir.join("ready"), &request.token) {
            stop_failed_candidate(&mut child, &target)?;
            return Err(error);
        }
        Ok(())
    })();
    match install {
        Ok(()) => receipt(
            &dir,
            "installed",
            "candidate ready; previous bundle retained",
            Some(&stage),
        ),
        Err(error) => {
            if !matching(&target)?.is_empty() {
                receipt(
                    &dir,
                    "rollback_blocked",
                    &format!("{error}; candidate process still running"),
                    Some(&stage),
                )?;
                return Err(error);
            }
            check_digest(&stage, &request.target_tree_sha256)?;
            swap(&target, &stage)?;
            File::open(parent)?.sync_all()?;
            File::open(&stage_dir)?.sync_all()?;
            check_digest(&target, &request.target_tree_sha256)?;
            if let Err(relaunch) = launch(
                &target,
                workspace.as_deref(),
                None,
                Some(&dir.join("state.json")),
            ) {
                receipt(
                    &dir,
                    "rolled_back_relaunch_failed",
                    &format!("{error}; {relaunch}"),
                    Some(&stage),
                )?;
                return Err(relaunch);
            }
            receipt(&dir, "rolled_back", &error.to_string(), Some(&stage))?;
            Err(error)
        }
    }
}
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 2 {
        eprintln!("usage: agent-max-updater REQUEST.json");
        std::process::exit(2);
    }
    if let Err(error) = run(Path::new(&args[1])) {
        eprintln!("Agent Max update: {error}");
        std::process::exit(1);
    }
}
