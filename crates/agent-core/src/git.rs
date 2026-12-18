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

pub mod task;

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The hard ceiling on a single `git` invocation. Past this the child is killed and an
/// `Err` reason returned, so a stalled git never hangs the workspace.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// The git binary every invocation here runs. Kept as one constant so the whole module
/// has a single dependency boundary.
const GIT_BIN: &str = "git";

/// One worktree-vs-`HEAD` change, or one untracked file: a workspace-relative path and
/// the unified diff describing it. Untracked files carry a whole-file addition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFileChange {
    pub path: String,
    pub diff: String,
    pub status: String,
    pub staged: bool,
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
        let porcelain = run_git(root, &["status", "--porcelain=v1", "-z", "-uall", "--", ".", ":(exclude).pi"])?;
        let entries = parse_porcelain(&porcelain);
        let has_head = run_git(root, &["rev-parse", "--verify", "HEAD"]).is_ok();

        let mut changes = Vec::new();
        for entry in entries {
            let diff = if entry.untracked {
                whole_file_addition(root, &entry.path)?
            } else if has_head {
                let raw = run_git(root, &["diff", "HEAD", "--", &entry.path])?;
                let text = String::from_utf8_lossy(&raw).into_owned();
                if text.is_empty() && entry.status == "A" {
                    whole_file_addition(root, &entry.path)?
                } else {
                    text
                }
            } else {
                let raw = run_git(root, &["diff", "--cached", "--", &entry.path])?;
                let text = String::from_utf8_lossy(&raw).into_owned();
                if text.is_empty() {
                    whole_file_addition(root, &entry.path)?
                } else {
                    text
                }
            };
            changes.push(WorktreeFileChange {
                path: entry.path,
                diff,
                status: entry.status,
                staged: entry.staged,
            });
        }
        Ok(changes)
    }

    /// Stage one workspace-relative path.
    pub fn stage(root: &Path, path: &str) -> Result<(), String> {
        validate_rel_path(path)?;
        run_git(root, &["add", "--", path])?;
        Ok(())
    }

    /// Unstage one workspace-relative path.
    pub fn unstage(root: &Path, path: &str) -> Result<(), String> {
        validate_rel_path(path)?;
        if run_git(root, &["rev-parse", "--verify", "HEAD"]).is_ok() {
            run_git(root, &["reset", "HEAD", "--", path])?;
        } else {
            run_git(root, &["rm", "--cached", "--", path])?;
        }
        Ok(())
    }

    /// Stage all working-tree changes.
    pub fn stage_all(root: &Path) -> Result<(), String> {
        run_git(root, &["add", "-A", "--", ".", ":(exclude).pi"])?;
        Ok(())
    }

    /// Unstage all staged changes.
    pub fn unstage_all(root: &Path) -> Result<(), String> {
        if run_git(root, &["rev-parse", "--verify", "HEAD"]).is_ok() {
            run_git(root, &["reset", "HEAD"])?;
        } else {
            let _ = run_git(root, &["rm", "-r", "--cached", "."]);
        }
        Ok(())
    }

    /// Discard changes to one workspace-relative file (restores tracked files or removes untracked).
    pub fn discard_file(root: &Path, path: &str) -> Result<(), String> {
        validate_rel_path(path)?;
        let tracked = run_git(root, &["ls-files", "--error-unmatch", "--", path]).is_ok();
        if tracked {
            let _ = run_git(root, &["reset", "HEAD", "--", path]);
            run_git(root, &["checkout", "--", path])?;
        } else {
            let full = root.join(path);
            if full.is_file() {
                std::fs::remove_file(&full)
                    .map_err(|err| format!("failed removing untracked {path}: {err}"))?;
            }
        }
        Ok(())
    }

    /// Compare-and-swap the recorded local commit, preserving the index and working files.
    pub fn undo_last_commit(root: &Path) -> Result<(String, String), String> {
        task::undo(root)
    }

    /// Safe local-only commit of all current working-tree changes.
    ///
    /// Returns `Ok(None)` when the directory is not a git repo, when there is nothing to commit,
    /// or when a merge/rebase/cherry-pick is in progress. Never pushes, amends, or bypasses hooks.
    pub fn commit_all(root: &Path, subject: &str) -> Result<Option<(String, String)>, String> {
        let subject = sanitize_commit_subject(subject);
        let Ok(git_dir_bytes) = run_git(root, &["rev-parse", "--git-dir"]) else {
            return Ok(None);
        };
        let git_dir_raw = String::from_utf8_lossy(&git_dir_bytes).trim().to_string();
        let git_dir = if Path::new(&git_dir_raw).is_absolute() {
            Path::new(&git_dir_raw).to_path_buf()
        } else {
            root.join(&git_dir_raw)
        };
        for sentinel in ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "rebase-merge", "rebase-apply"] {
            if git_dir.join(sentinel).exists() {
                return Ok(None);
            }
        }

        let status = run_git(root, &["status", "--porcelain=v1", "-z", "--", ".", ":(exclude).pi"])?;
        if status.is_empty() {
            return Ok(None);
        }

        run_git(root, &["add", "-A", "--", ".", ":(exclude).pi"])?;
        run_git(root, &["commit", "-m", &subject])?;
        let hash = task::record(root, &git_dir)?;
        Ok(Some((hash, subject)))
    }
}

struct PorcelainEntry {
    path: String,
    status: String,
    staged: bool,
    untracked: bool,
}

fn parse_porcelain(bytes: &[u8]) -> Vec<PorcelainEntry> {
    let mut entries = Vec::new();
    let mut parts = bytes.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(raw) = parts.next() {
        if raw.len() < 4 {
            continue;
        }
        let x = raw[0] as char;
        let y = raw[1] as char;
        let path = String::from_utf8_lossy(&raw[3..]).into_owned();
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _ = parts.next();
        }
        let untracked = x == '?' && y == '?';
        let staged = !untracked && x != ' ';
        let status = if untracked {
            "A".to_string()
        } else if x == 'D' || y == 'D' {
            "D".to_string()
        } else if x == 'R' || y == 'R' {
            "R".to_string()
        } else if x == 'A' {
            "A".to_string()
        } else {
            "M".to_string()
        };
        entries.push(PorcelainEntry { path, status, staged, untracked });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

fn validate_rel_path(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return Err(format!("invalid workspace-relative path: {path:?}"));
    }
    Ok(())
}

fn sanitize_commit_subject(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or("").trim();
    let clean: String = line.chars().take(72).collect();
    if clean.is_empty() {
        "Apply verified task".to_string()
    } else {
        clean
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
    let full=root.join(path);
    let metadata=std::fs::symlink_metadata(&full).map_err(|err|format!("failed reading untracked file {path}: {err}"))?;
    if metadata.file_type().is_symlink(){
        return Ok(format!("diff --git a/{path} b/{path}\nnew file mode 120000\nSymbolic link added; target not dereferenced.\n"));
    }
    if !metadata.is_file(){return Ok(format!("diff --git a/{path} b/{path}\nNon-regular file added; content not shown.\n"));}
    let binary=||format!("diff --git a/{path} b/{path}\nnew file mode 100644\nBinary file added ({} bytes). Content not shown.\n",metadata.len());
    let mut file=std::fs::File::open(full).map_err(|err|format!("failed reading untracked file {path}: {err}"))?;
    // Git's binary heuristic starts with NUL; invalid UTF-8 is also not a textual diff.
    // Probe only a small prefix so large binary assets never enter the review payload.
    let mut bytes=Vec::new();
    file.by_ref().take(8192).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.contains(&0)||std::str::from_utf8(&bytes).is_err_and(|e|e.error_len().is_some()){return Ok(binary());}
    file.read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.contains(&0){return Ok(binary());}
    let Ok(text)=String::from_utf8(bytes)else{return Ok(binary());};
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, MutexGuard};

    // The git-unavailable test mutates PATH for the whole process, so every test that
    // touches the git binary holds this lock to keep the two from racing.
    static GIT_TESTS_LOCK: Mutex<()> = Mutex::new(());

    pub(super) fn lock_git_tests() -> MutexGuard<'static, ()> {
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

    #[test]
    fn untracked_binary_and_symlink_are_summary_only(){
        let _guard=lock_git_tests();
        let root=temp_dir("binary-review");
        git_ok(&root,&["init","-q"]);
        std::fs::write(root.join("image.png"),b"\x89PNG\r\n\0IHDR").unwrap();
        #[cfg(unix)] std::os::unix::fs::symlink("/etc/passwd",root.join("link")).unwrap();
        let changes=Worktree::changes(&root).unwrap();
        let image=changes.iter().find(|c|c.path=="image.png").unwrap();
        assert!(image.diff.contains("Binary file added"));
        assert!(!image.diff.contains("IHDR"));
        #[cfg(unix)]{
            let link=changes.iter().find(|c|c.path=="link").unwrap();
            assert!(link.diff.contains("target not dereferenced"));
            assert!(!link.diff.contains("/etc/passwd"));
        }
        std::fs::remove_dir_all(root).unwrap();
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

    #[test]
    fn stage_unstage_and_commit_all_work_cleanly() {
        let _guard = lock_git_tests();
        let root = temp_dir("stage-commit");
        git_ok(&root, &["init", "-q"]);
        git_ok(&root, &["config", "user.name", "Test"]);
        git_ok(&root, &["config", "user.email", "test@example.com"]);

        std::fs::write(root.join("a.txt"), "v1\n").unwrap();
        git_ok(&root, &["add", "a.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "init"]);

        std::fs::write(root.join("a.txt"), "v2\n").unwrap();
        let changes = Worktree::changes(&root).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(!changes[0].staged);
        assert_eq!(changes[0].status, "M");

        Worktree::stage(&root, "a.txt").unwrap();
        let changes = Worktree::changes(&root).unwrap();
        assert!(changes[0].staged);

        Worktree::unstage(&root, "a.txt").unwrap();
        let changes = Worktree::changes(&root).unwrap();
        assert!(!changes[0].staged);

        let committed = Worktree::commit_all(&root, "Update a.txt").unwrap();
        assert!(committed.is_some());
        assert!(Worktree::changes(&root).unwrap().is_empty());
        assert_eq!(Worktree::commit_all(&root, "No-op").unwrap(), None);

        // Undo last commit keeps edits staged, and discard restores tracked file cleanly.
        let (_, undone_subj) = Worktree::undo_last_commit(&root).unwrap();
        assert_eq!(undone_subj, "Update a.txt");
        assert_eq!(Worktree::changes(&root).unwrap().len(), 1);
        Worktree::discard_file(&root, "a.txt").unwrap();
        assert!(Worktree::changes(&root).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "v1\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn isolated_task_preserves_staged_untracked_and_concurrent_edits() {
        let _guard = lock_git_tests();
        let root = temp_dir("task-only");
        git_ok(&root, &["init", "-q"]);
        git_ok(&root, &["config", "user.name", "Test"]);
        git_ok(&root, &["config", "user.email", "test@example.com"]);
        let write = |path:&str, text:&str| std::fs::write(root.join(path),text).unwrap();
        write("human", "baseline");
        write("code", "before");
        git_ok(&root,&["add","."]);
        git_ok(&root,&["commit","-qm","base"]);
        write("human","staged");
        git_ok(&root,&["add","human"]);
        write("human","unstaged");
        write("draft","untracked");
        let mut task = task::Task::begin(&root);
        for path in ["code","new [file]"] {
            task.before_write(path);
            write(path,"built");
            task.wrote(path);
        }
        task.commit("verified").unwrap().unwrap();
        let show = |path:&str| run_git(&root,&["show",path]).unwrap();
        assert_eq!(show("HEAD:human"), b"baseline");
        assert_eq!(show(":human"), b"staged");
        assert_eq!(std::fs::read(root.join("human")).unwrap(), b"unstaged");
        assert_eq!(show("HEAD:code"), b"built");
        assert!(run_git(&root,&["show","HEAD:draft"]).is_err());
        assert_eq!(show("HEAD:new [file]"), b"built");
        Worktree::undo_last_commit(&root).unwrap();
        assert_eq!(show(":human"), b"staged");
        assert_eq!(show(":code"), b"built");
        assert_eq!(show("HEAD:code"), b"before");
        assert!(Worktree::undo_last_commit(&root).is_err());

        let mut task = task::Task::begin(&root);
        task.before_write("draft");
        write("draft","overlap");
        task.wrote("draft");
        assert!(task.commit("overlap").is_err());
        let mut task = task::Task::begin(&root);
        task.before_write("clean");
        write("clean","task");
        task.wrote("clean");
        write("clean","external");
        assert!(task.commit("conflict").is_err());
        git_ok(&root,&["commit","-qm","external"]);
        assert!(Worktree::undo_last_commit(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
