//! A verification identity includes actual changed file bytes, not only timestamps or dirty status.
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub head: String,
    pub fingerprint: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub content_fingerprint: Option<String>,
}
fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}
fn hash_bytes(root: &Path, bytes: &[u8]) -> Option<String> {
    let mut child = Command::new("git")
        .arg("hash-object")
        .arg("--stdin")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(bytes).ok()?;
    let out = child.wait_with_output().ok()?;
    out.status
        .success()
        .then(|| {
            String::from_utf8(out.stdout)
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .flatten()
}
/// Hash Git-visible changed bytes and a content identity independent of commit/index.
pub fn capture(root: &Path) -> Option<Revision> {
    capture_paths(root, false)
}
/// Used only to confirm an exact host-authorized Direction replacement did not
/// also change any other Git-visible source or index state.
pub fn capture_except_direction(root: &Path) -> Option<Revision> {
    capture_paths(root, true)
}
fn capture_paths(root: &Path, omit_direction: bool) -> Option<Revision> {
    let mut paths = vec!["--", ".", ":(exclude).pi"];
    if omit_direction { paths.push(":(exclude)PROJECT_DIRECTION.md"); }
    let status = git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-renames",
            "-z",
            "-uall",
        ].into_iter().chain(paths.iter().copied()).collect::<Vec<_>>().as_slice(),
    )?;
    let text = std::str::from_utf8(&status).ok()?;
    let mut head = None;
    let mut branch = None;
    let mut components = Vec::new();
    let mut content = std::collections::BTreeMap::new();
    let staged = git(
        root,
        &["ls-files", "--stage", "-z"].into_iter().chain(paths.iter().copied()).collect::<Vec<_>>(),
    )?;
    for record in std::str::from_utf8(&staged).ok()?.split_terminator('\0') {
        let (meta, path) = record.split_once('\t')?;
        let mut meta = meta.split_whitespace();
        let mode = meta.next()?;
        let hash = meta.next()?;
        if meta.next()? != "0" {
            return None;
        }
        content.insert(path.to_owned(), (mode.to_owned(), hash.to_owned()));
    }
    for entry in text.split_terminator('\0') {
        if let Some(value) = entry.strip_prefix("# branch.oid ") {
            head = Some(value.to_owned());
            continue;
        }
        if let Some(value) = entry.strip_prefix("# branch.head ") {
            branch = Some(value.to_owned());
            continue;
        }
        if entry.starts_with('#') {
            continue;
        }
        let path = if let Some(path) = entry.strip_prefix("? ") {
            path
        } else if entry.starts_with("1 ") {
            entry.splitn(9, ' ').nth(8)?
        } else {
            return None;
        };
        let full = root.join(path);
        let digest = match full.symlink_metadata() {
            Ok(m) if m.is_file() => {
                let raw =
                    String::from_utf8(git(root, &["hash-object", "--no-filters", "--", path])?)
                        .ok()?
                        .trim()
                        .to_owned();
                #[cfg(unix)]
                let mode = if std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o100 != 0
                {
                    "100755"
                } else {
                    "100644"
                };
                #[cfg(not(unix))]
                let mode = "100644";
                content.insert(path.into(), (mode.into(), raw.clone()));
                raw
            }
            Ok(m) if m.file_type().is_symlink() => {
                let target = std::fs::read_link(full).ok()?;
                let digest = hash_bytes(root, target.to_str()?.as_bytes())?;
                content.insert(path.into(), ("120000".into(), digest.clone()));
                digest
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                content.remove(path);
                "deleted".into()
            }
            _ => return None,
        };
        components.push((entry.to_owned(), digest));
    }
    components.sort_unstable();
    Some(Revision {
        head: head?,
        branch,
        fingerprint: hash_bytes(root, &serde_json::to_vec(&components).ok()?)?,
        content_fingerprint: hash_bytes(root, &serde_json::to_vec(&content).ok()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authorized_direction_transition_does_not_cover_other_edits() {
        let root = std::env::temp_dir().join(format!("desk-revision-direction-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(git(&root, &["init", "-q"]).is_some());
        std::fs::write(root.join("source"), "original").unwrap();
        std::fs::write(root.join(crate::direction::AUTHORITATIVE_FILE), "original direction").unwrap();
        let before = capture(&root).unwrap();
        let other = capture_except_direction(&root).unwrap();
        std::fs::write(root.join(crate::direction::AUTHORITATIVE_FILE), "approved new direction").unwrap();
        assert_ne!(capture(&root).unwrap(), before);
        assert_eq!(capture_except_direction(&root).unwrap(), other);
        std::fs::write(root.join("source"), "intervening edit").unwrap();
        assert_ne!(capture_except_direction(&root).unwrap(), other);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn dirty_same_size_edit_changes_exact_revision() {
        let root = std::env::temp_dir().join(format!("desk-revision-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(git(&root, &["init", "-q"]).is_some());
        std::fs::write(root.join("a"), "aaaa\n").unwrap();
        let first = capture(&root).unwrap();
        std::fs::write(root.join("a"), "bbbb\n").unwrap();
        let second = capture(&root).unwrap();
        assert_ne!(first, second);
        assert_eq!(second, capture(&root).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
}
