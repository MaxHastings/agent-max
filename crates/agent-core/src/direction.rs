//! Per-workspace direction: the operator's standing instructions for this
//! workspace, persisted as `.pi/direction.md` under the workspace root (the
//! directory the agent process was started in). Every launch reads the saved
//! direction and reports it over the protocol, and every turn injects it into
//! the system prompt so fresh and resumed turns work under the same direction.

use std::path::PathBuf;

/// `.pi/direction.md` beneath the workspace root, or `None` when there is no
/// working directory to hang it under.
fn path() -> Option<PathBuf> {
    match std::env::current_dir() {
        Ok(root) => Some(root.join(".pi").join("direction.md")),
        Err(_) => None,
    }
}

/// The saved direction, `None` when the file is absent, unreadable, or blank.
pub fn read() -> Option<String> {
    let contents = std::fs::read_to_string(path()?).ok()?;
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Persist `text` as the workspace direction, creating `.pi/` if needed.
pub fn write(text: &str) -> std::io::Result<()> {
    let path =
        path().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "no working directory"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, text)
}
