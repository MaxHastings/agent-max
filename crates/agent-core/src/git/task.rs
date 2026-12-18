//! Only a direct, observed write to a clean path establishes ownership.
//! Unattributed shell edits and concurrent changes stay in Review.
use super::{run_git, sanitize_commit_subject};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

struct Snapshot {
    head: String,
    branch: String,
    dirty: BTreeSet<String>,
    staged: BTreeSet<String>,
}

impl Snapshot {
    fn read(root: &Path) -> Result<Self> {
        let bytes = run_git(
            root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--no-renames",
                "-z",
                "-uall",
                "--",
                ".",
                ":(exclude).pi",
            ],
        )?;
        let status =
            std::str::from_utf8(&bytes).map_err(|_| "Non-UTF8 paths require manual review")?;
        let mut state = Self {
            head: String::new(),
            branch: String::new(),
            dirty: BTreeSet::new(),
            staged: BTreeSet::new(),
        };
        for record in status.split_terminator('\0') {
            if let Some(value) = record.strip_prefix("# branch.oid ") {
                state.head = value.into();
            } else if let Some(value) = record.strip_prefix("# branch.head ") {
                state.branch = value.into();
            } else if let Some(path) = record.strip_prefix("? ") {
                state.dirty.insert(path.into());
            } else if record.starts_with("1 ") {
                let path = record.splitn(9, ' ').nth(8).ok_or("Malformed git status")?;
                if record.as_bytes()[2] != b'.' {
                    state.staged.insert(path.into());
                }
                state.dirty.insert(path.into());
            } else if !record.starts_with('#') {
                return Err("Unresolved git state. Review changes manually.".into());
            }
        }
        if state.head.is_empty() || state.branch.is_empty() {
            return Err("Cannot identify Git baseline".into());
        }
        Ok(state)
    }
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    String::from_utf8(run_git(root, args)?)
        .map(|s| s.trim_end().into())
        .map_err(|e| e.to_string())
}

fn git_dir(root: &Path) -> Result<PathBuf> {
    let dir = PathBuf::from(git_text(root, &["rev-parse", "--absolute-git-dir"])?);
    for name in [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        if dir.join(name).exists() {
            return Err("Git operation in progress".into());
        }
    }
    Ok(dir)
}

fn fingerprint(root: &Path, path: &str) -> Result<String> {
    let file = root.join(path);
    if !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!("Review {path} manually"));
    }
    git_text(root, &["hash-object", "--no-filters", "--", path])
}

pub struct Task {
    root: PathBuf,
    start: Result<Snapshot>,
    owned: BTreeMap<String, String>,
    conflict: Option<String>,
}

impl Task {
    pub fn begin(root: &Path) -> Self {
        Self {
            root: root.into(),
            start: Snapshot::read(root),
            owned: BTreeMap::new(),
            conflict: None,
        }
    }

    pub fn before_write(&mut self, path: &str) {
        if self.start.is_err() || self.conflict.is_some() {
            return;
        }
        let clean = self.start.as_ref().is_ok_and(|s| !s.dirty.contains(path));
        let unchanged = if let Some(expected) = self.owned.get(path) {
            fingerprint(&self.root, path).as_ref() == Ok(expected)
        } else {
            Snapshot::read(&self.root).is_ok_and(|s| !s.dirty.contains(path))
        };
        if !clean || !unchanged {
            self.conflict = Some(format!(
                "{path} has edits outside this task. Review before committing."
            ));
        }
    }

    pub fn wrote(&mut self, path: &str) {
        if self.start.is_err() || self.conflict.is_some() {
            return;
        }
        match fingerprint(&self.root, path) {
            Ok(hash) => {
                self.owned.insert(path.into(), hash);
            }
            Err(e) => self.conflict = Some(e),
        }
    }

    /// Shell-generated/unattributed changes intentionally cannot become owned
    /// merely because the model subsequently edits them. Surface this early.
    pub fn unowned_paths(&self)->Vec<String>{
        let (Ok(start),Ok(now))=(&self.start,Snapshot::read(&self.root)) else{return vec![];};
        now.dirty.difference(&start.dirty).filter(|p|!self.owned.contains_key(*p)).cloned().collect()
    }

    pub fn commit(&self, title: &str) -> Result<Option<(String, String)>> {
        let Ok(start) = &self.start else {
            if run_git(&self.root, &["rev-parse", "--git-dir"]).is_ok() {
                return Err("No safe task baseline".into());
            }
            return Ok(None);
        };
        if let Some(reason) = &self.conflict {
            return Err(reason.clone());
        }
        let root = &self.root;
        let now = Snapshot::read(root)?;
        if now.head != start.head || now.branch != start.branch {
            return Err("HEAD changed during this task".into());
        }
        // Only explicitly tracked paths. Never stage a newly discovered workspace change.
        let paths: Vec<_> = now
            .dirty
            .difference(&start.dirty)
            .map(String::as_str)
            .collect();
        if paths.is_empty() {
            return Ok(None);
        }
        for &path in &paths {
            if now.staged.contains(path) || self.owned.get(path) != Some(&fingerprint(root, path)?)
            {
                return Err(format!(
                    "Unattributed change to {path}. Review before committing."
                ));
            }
        }
        let dir = git_dir(root)?;
        let subject = sanitize_commit_subject(title);
        let mut add = vec!["--literal-pathspecs", "add", "-N", "--"];
        add.extend_from_slice(&paths);
        run_git(root, &add)?;
        let mut commit = vec![
            "--literal-pathspecs",
            "commit",
            "--only",
            "-m",
            &subject,
            "--",
        ];
        commit.extend_from_slice(&paths);
        if let Err(err) = run_git(root, &commit) {
            // Clear only the intent-to-add entries this attempt introduced.
            let mut reset = vec!["--literal-pathspecs", "reset", "-q", "--"];
            reset.extend_from_slice(&paths);
            let _ = run_git(root, &reset);
            return Err(err);
        }
        Ok(Some((record(root, &dir)?, subject)))
    }
}

/// Receipt lives in the worktree's private git directory, outside versioned files.
pub(super) fn record(root: &Path, dir: &Path) -> Result<String> {
    let state = Snapshot::read(root)?;
    fs::write(
        dir.join("agent-max-undo"),
        format!("{}\n{}", state.head, state.branch),
    )
    .map_err(|e| e.to_string())?;
    Ok(state.head.chars().take(12).collect())
}

pub(super) fn undo(root: &Path) -> Result<(String, String)> {
    let dir = git_dir(root)?;
    let path = dir.join("agent-max-undo");
    let receipt = fs::read_to_string(&path).map_err(|_| "No Agent Max commit to undo")?;
    let state = Snapshot::read(root)?;
    if receipt != format!("{}\n{}", state.head, state.branch) {
        return Err("HEAD no longer matches the Agent Max commit".into());
    }
    if !git_text(root, &["branch", "-r", "--contains", &state.head])?.is_empty() {
        return Err("Commit already reachable from a remote branch".into());
    }
    let subject = git_text(root, &["log", "-1", "--pretty=%s", &state.head])?;
    let parents = git_text(root, &["log", "-1", "--pretty=%P", &state.head])?;
    let hash = if parents.is_empty() {
        run_git(root, &["update-ref", "-d", "HEAD", &state.head])?;
        "unborn".into()
    } else {
        if parents.contains(' ') {
            return Err("Cannot undo a merge".into());
        }
        run_git(
            root,
            &[
                "update-ref",
                "-m",
                "Agent Max Undo",
                "HEAD",
                &parents,
                &state.head,
            ],
        )?;
        parents.chars().take(12).collect()
    };
    let _ = fs::remove_file(path);
    Ok((hash, subject))
}
