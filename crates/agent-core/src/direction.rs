//! Per-workspace direction: the operator's standing instructions for this
//! workspace, persisted as `.pi/direction.md` under the workspace root (the
//! directory the agent process was started in). Every launch reads the saved
//! direction and reports it over the protocol, and every turn injects it into
//! the system prompt so fresh and resumed turns work under the same direction.

use std::path::PathBuf;

use protocol::milestones::{Milestone, MilestonePlan};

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
        path().ok_or_else(|| std::io::Error::other("no working directory"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, text)
}

/// The workspace's milestone roadmap, parsed from `PROJECT_DIRECTION.md` at the
/// workspace root (the directory the agent process was started in). A missing,
/// unreadable, or blank file — or one without a `## Milestones` section —
/// yields no milestones, so every consumer keeps working unchanged.
pub fn read_milestones() -> Option<MilestonePlan> {
    let root = std::env::current_dir().ok()?;
    protocol::milestones::read_from(&root)
}

/// The workspace's CURRENT milestone, when its `PROJECT_DIRECTION.md` declares
/// one. `None` when the file is absent, malformed, or carries no `CURRENT`.
pub fn active_milestone() -> Option<Milestone> {
    read_milestones()?.active().cloned()
}

/// A short note naming the workspace's CURRENT milestone and its exit criteria,
/// for injecting into a system prompt or discovery prompt. `None` when the
/// workspace declares no active milestone, so callers keep their current
/// behavior unchanged.
pub fn active_milestone_note() -> Option<String> {
    let milestone = active_milestone()?;
    let mut note = format!(
        "The workspace's active milestone is \"{}\" (Milestone {}, status CURRENT).",
        milestone.title, milestone.number
    );
    if let Some(criteria) = &milestone.exit_criteria {
        note.push_str(&format!(" Its exit criteria: {criteria}"));
    }
    Some(note)
}

pub fn verify_command() -> Option<String> {
    if let Some(command) = crate::settings::workspace_field("verify_command") {
        return Some(command);
    }
    let doc = std::fs::read_to_string("PROJECT_DIRECTION.md").ok()?;
    let mut lines = doc.lines().map(str::trim);
    lines.find(|line| *line == "## Verify Command")?;
    let first = lines.find(|line| !line.is_empty())?;
    let command = if first.starts_with("```") {
        lines.take_while(|line| !line.starts_with("```")).collect::<Vec<_>>().join("\n")
    } else if first.starts_with('#') {
        return None;
    } else {
        first.trim_matches('`').trim().to_string()
    };
    (!command.is_empty()).then_some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_milestone_helpers_never_panic_whatever_the_workspace_holds() {
        // The helpers read PROJECT_DIRECTION.md under the process working
        // directory: absent, blank, or malformed content all degrade to None
        // rather than failing, so the consumer path stays usable everywhere.
        let _ = read_milestones();
        let _ = active_milestone();
    }
}
