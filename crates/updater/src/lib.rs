//! Deterministic self-update handoff. No model, shell evaluation, network, or profile migration.
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const BUNDLE_NAME: &str = "Agent Max.app";
pub const BUNDLE_ID: &str = "dev.maxhastings.agent-max";
pub const EXECUTABLE: &str = "Contents/MacOS/Agent Max";
pub const WORKER: &str = "Contents/MacOS/agent-core";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub target_bundle: PathBuf,
    pub candidate_bundle: PathBuf,
    pub old_gui_pid: u32,
    pub worker_pids: Vec<u32>,
    pub candidate_tree_sha256: String,
    pub target_tree_sha256: String,
    pub profile_root: PathBuf,
    pub workspace_path: Option<PathBuf>,
    pub token: String,
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
pub fn valid_token(value: &str) -> bool {
    (32..=128).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn parse_sha256(bytes: &[u8]) -> io::Result<String> {
    let hex = bytes
        .get(..64)
        .ok_or_else(|| invalid("short SHA-256 output"))?;
    if !hex.iter().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("invalid SHA-256 output"));
    }
    Ok(String::from_utf8_lossy(hex).to_ascii_lowercase())
}
fn hash_file(path: &Path) -> io::Result<String> {
    // Feed bytes through stdin: no path interpolation or shell, and no file-name parsing.
    let output = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(File::open(path)?)
        .output()?;
    if !output.status.success() {
        return Err(invalid("SHA-256 failed"));
    }
    parse_sha256(&output.stdout)
}
fn manifest(root: &Path, dir: &Path, result: &mut Vec<u8>) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let md = fs::symlink_metadata(&path)?;
        if md.file_type().is_symlink() {
            return Err(invalid(format!("symlink in bundle: {}", path.display())));
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| invalid("path escaped bundle"))?;
        use std::os::unix::ffi::OsStrExt;
        let name = rel.as_os_str().as_bytes();
        // Length-prefix every name so even newline/unusual filenames cannot collide.
        result.extend_from_slice(&(name.len() as u64).to_be_bytes());
        result.extend_from_slice(name);
        result.extend_from_slice(&(md.mode() & 0o7777).to_be_bytes());
        if md.is_dir() {
            result.push(b'D');
            manifest(root, &path, result)?;
        } else if md.is_file() {
            result.push(b'F');
            result.extend_from_slice(&md.len().to_be_bytes());
            result.extend_from_slice(hash_file(&path)?.as_bytes());
        } else {
            return Err(invalid("non-regular file in bundle"));
        }
    }
    Ok(())
}
/// Content identity of every path, mode and regular-file byte in the bundle.
/// Rejects symlinks/special files because updater cannot safely copy them.
pub fn tree_digest(bundle: &Path) -> io::Result<String> {
    if !fs::symlink_metadata(bundle)?.is_dir() {
        return Err(invalid("bundle is not a regular directory"));
    }
    let mut bytes = b"AgentMax-bundle-tree-v1\0".to_vec();
    manifest(bundle, bundle, &mut bytes)?;
    let mut child = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| invalid("no hash input"))?
        .write_all(&bytes)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(invalid("SHA-256 failed"));
    }
    parse_sha256(&output.stdout)
}
/// Do not trust a ready path supplied by the model; only this deterministic path is accepted.
pub fn handoff_dir(profile: &Path, token: &str) -> io::Result<PathBuf> {
    if !valid_token(token) {
        return Err(invalid("invalid update token"));
    }
    Ok(profile.join("update").join(token))
}
/// Create a new file exclusively, sync it, and then rename within its own directory.
/// Destination must not already exist (private one-shot handoff directory).
pub fn write_marker(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(invalid("marker already exists"));
    }
    let temp = path.with_extension("tmp");
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&temp, path)?;
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}
/// Fixed bundle family, executable layout and local ad-hoc signature check.
pub fn verify_bundle(bundle: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(bundle)?.is_dir()
        || bundle.file_name().and_then(|s| s.to_str()) != Some(BUNDLE_NAME)
    {
        return Err(invalid("unexpected bundle name or directory type"));
    }
    let contents = bundle.join("Contents/Info.plist");
    for (key, expected) in [
        ("CFBundleIdentifier", BUNDLE_ID),
        ("CFBundleExecutable", "Agent Max"),
    ] {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(&contents)
            .output()?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
            return Err(invalid(format!("unexpected {key}")));
        }
    }
    for name in [EXECUTABLE, WORKER] {
        let md = fs::symlink_metadata(bundle.join(name))?;
        if !md.is_file() || md.permissions().mode() & 0o111 == 0 {
            return Err(invalid("missing executable"));
        }
    }
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(bundle)
        .output()?;
    if !output.status.success() {
        return Err(invalid(format!(
            "invalid bundle signature: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}
