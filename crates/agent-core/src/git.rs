//! Worktree inspection behind a single `git` boundary.
//!
//! `Worktree::changes` answers one question for a workspace root: what differs from
//! `HEAD` right now, and what is entirely new? Every tracked modification and deletion
//! comes back as its unified diff straight from `git diff HEAD`; every untracked file
//! (as `git ls-files --others` reports it) comes back as a whole-file addition rendered
//! in the same `diff --git` shape. The paths on each record are workspace-relative.
//!
//! Every invocation goes through `run_git`, which spawns `git -C <root> ...` with piped
//! streams drained on helper threads and a hard bounded wait: once the deadline passes
//! the child is killed, its readers unwound at EOF, and an `Err` reason is returned.
//! Nothing here can hang a caller, whether `git` stalls on a lock, a slow filesystem,
//! or a hostile repository.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The hard ceiling on a single `git` invocation. Past this the child is killed and an
/// `Err` reason returned, so a stalled git never hangs the workspace.
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

/// The git binary every invocation here runs. Kept as one constant so the whole module
/// has a single dependency boundary.
const GIT_BIN: &str = "git";

/// One worktree-vs-`HEAD` change, or one untracked file: a workspace-relative path and
/// the unified diff describing it. Untracked files carry a whole-file addition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFileChange {
    pub path: String,
    pub diff: String,
}

/// The worktree of a single workspace root. All access to git from this crate goes
/// through this type, so callers never build a `Command` themselves.
pub struct Worktree;

impl Worktree {
    /// Every change in the worktree at `root` relative to `HEAD`: tracked modifications
    /// and deletions with their unified diffs, then every untracked file as a whole-file
    /// addition. Returns `Err` with the reason when git is missing, fails, or overruns
    /// [`GIT_TIMEOUT`] — it never hangs.
    pub fn changes(root: &Path) -> Result<Vec<WorktreeFileChange>, String> {
        let tracked = split_nul(&run_git(root, &["diff", "HEAD", "--name-only", "-z"])?)?;
        let mut changes = Vec::new();
        for path in tracked {
            let diff = run_git(root, &["diff", "HEAD", "--", &path])?;
            changes.push(WorktreeFileChange {
                path,
                diff: String::from_utf8_lossy(&diff).into_owned(),
            });
        }
        let untracked = split_nul(&run_git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?)?;
        for path in untracked {
            let diff = whole_file_addition(root, &path)?;
            changes.push(WorktreeFileChange { path, diff });
        }
        Ok(changes)
    }
}

/// Runs `git -C <root> <args>` with piped streams drained on helper threads and a hard
/// bounded wait. On exit the stdout bytes come back; on a nonzero exit or an overrun of
/// [`GIT_TIMEOUT`] (child killed, readers unwound at EOF) an `Err` reason does.
fn run_git(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(GIT_BIN)
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to launch `{GIT_BIN}`: {err}"))?;

    let mut stdout = child.stdout.take().expect("stdout was piped");
    let mut stderr = child.stderr.take().expect("stderr was piped");
    let out_reader = thread::spawn(move || drain(&mut stdout));
    let err_reader = thread::spawn(move || drain(&mut stderr));

    let status = wait_bounded(&mut child)?;
    let out = out_reader
        .join()
        .map_err(|_| "git stdout reader panicked")?
        .map_err(|err| format!("`{GIT_BIN}` output could not be read: {err}"))?;
    let err = err_reader
        .join()
        .map_err(|_| "git stderr reader panicked")?
        .map_err(|err| format!("`{GIT_BIN}` stderr could not be read: {err}"))?;

    if !status.success() {
        return Err(format!(
            "`{GIT_BIN} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&err).trim()
        ));
    }
    Ok(out)
}

/// Reads a piped git stream to EOF, mapping any read failure to an `Err` reason.
fn drain(pipe: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    pipe.read_to_end(&mut buf)
        .map_err(|err| format!("failed reading git output: {err}"))?;
    Ok(buf)
}

/// Waits for `child` until [`GIT_TIMEOUT`] passes; on the deadline the child is killed,
/// reaped, and an `Err` reason returned. This is the hard bound that keeps a stalled
/// git from ever hanging the caller.
fn wait_bounded(child: &mut Child) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("failed waiting for git: {err}"))?
        {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "`{GIT_BIN}` did not finish within {}s and was killed",
                GIT_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Renders an untracked file as a whole-file addition in unified-diff shape:
/// `diff --git` header, `new file mode`, `--- /dev/null`, `+++ b/<path>`, and one hunk
/// adding every line. Empty files get the header without a hunk, matching what git shows.
fn whole_file_addition(root: &Path, path: &str) -> Result<String, String> {
    let bytes = std::fs::read(root.join(path))
        .map_err(|err| format!("failed reading untracked file {path}: {err}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last().map(|last| last.is_empty()) == Some(true) {
        lines.pop();
    }
    let mut diff = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
    );
    if !lines.is_empty() {
        diff.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
        for line in &lines {
            diff.push('+');
            diff.push_str(line);
            diff.push('\n');
        }
    }
    Ok(diff)
}

/// Splits NUL-separated git output (from `--name-only -z` / `ls-files -z`) into
/// workspace-relative path strings, dropping any trailing empty field.
fn split_nul(bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|_| "git returned a non-UTF-8 path list")?;
    let mut paths: Vec<String> = text
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, MutexGuard};

    // The git-unavailable test mutates PATH for the whole process, so every test that
    // touches the git binary holds this lock to keep the two from racing.
    static GIT_TESTS_LOCK: Mutex<()> = Mutex::new(());

    fn lock_git_tests() -> MutexGuard<'static, ()> {
        GIT_TESTS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A fresh temp directory unique to this test process and invocation.
    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "agent-core-git-test-{}-{}-{}",
            std::process::id(),
            tag,
            seq
        ));
        std::fs::create_dir_all(&dir).expect("temp dir created");
        dir
    }

    /// Runs a git command with test identities baked in, so no global git config is needed.
    fn git_ok(root: &Path, args: &[&str]) {
        let status = Command::new(GIT_BIN)
            .arg("-C")
            .arg(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git ran");
        assert!(status.success(), "git {args:?} failed");
    }

    /// Seed commit, tracked modification, untracked addition: `changes` must report both
    /// workspace-relative paths, the modification with its diff hunks, and the new file
    /// as a whole-file addition.
    #[test]
    fn changes_reports_modifications_and_untracked_files() {
        let _guard = lock_git_tests();
        let root = temp_dir("repo");
        git_ok(&root, &["init", "-q"]);

        std::fs::write(root.join("tracked.txt"), "one\ntwo\n").expect("write seed");
        git_ok(&root, &["add", "tracked.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "seed"]);

        std::fs::write(root.join("tracked.txt"), "one\nTWO changed\n").expect("modify");
        std::fs::write(root.join("added.txt"), "fresh\n").expect("add untracked");

        let changes = Worktree::changes(&root).expect("changes reported");

        let mut paths: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, vec!["added.txt", "tracked.txt"], "workspace-relative paths");

        let tracked = changes.iter().find(|c| c.path == "tracked.txt").expect("tracked.txt");
        assert!(tracked.diff.contains("a/tracked.txt") && tracked.diff.contains("b/tracked.txt"),
            "diff header: {}", tracked.diff);
        assert!(tracked.diff.contains("@@"), "expected a hunk header: {}", tracked.diff);
        assert!(tracked.diff.contains("-two"), "expected removed old line: {}", tracked.diff);
        assert!(tracked.diff.contains("+TWO changed"), "expected added new line: {}", tracked.diff);

        let added = changes.iter().find(|c| c.path == "added.txt").expect("added.txt");
        assert!(added.diff.contains("new file mode"), "untracked marked as new file: {}", added.diff);
        assert!(added.diff.contains("--- /dev/null"), "untracked has no old side: {}", added.diff);
        assert!(added.diff.contains("+++ b/added.txt"), "untracked new-side path: {}", added.diff);
        assert!(added.diff.contains("@@ -0,0 +1,1 @@") && added.diff.contains("+fresh"),
            "whole-file hunk adds every line: {}", added.diff);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// With the git binary unavailable the first invocation fails to spawn, and the call
    /// returns an `Err` reason immediately — no hang, no waiting out the deadline.
    #[test]
    fn missing_git_binary_returns_error_quickly() {
        let _guard = lock_git_tests();
        let original = std::env::var("PATH").ok();
        std::env::set_var("PATH", "/nonexistent-dir-agent-core-git-test");

        let started = Instant::now();
        let result = Worktree::changes(Path::new("."));

        match original {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }

        let elapsed = started.elapsed();
        let err = result.expect_err("git unavailable must fail");
        assert!(err.contains("failed to launch"), "unexpected reason: {err}");
        assert!(elapsed < Duration::from_secs(2), "expected a fast failure, took {elapsed:?}");
    }
}
