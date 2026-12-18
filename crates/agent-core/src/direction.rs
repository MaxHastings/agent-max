//! Per-workspace direction: the operator's standing instructions for this
//! workspace, persisted as `PROJECT_DIRECTION.md` under the workspace root (the
//! directory the agent process was started in). Every launch reads the saved
//! direction and reports it over the protocol, and every turn injects it into
//! the system prompt so fresh and resumed turns work under the same direction.
//!
//! The historical `.pi/direction.md` is only a read-only fallback when the
//! authoritative document is absent. Writes never target the legacy file.

use std::path::Path;

use protocol::milestones::{Milestone, MilestonePlan};

/// The saved direction, `None` when no document is present, readable, or blank.
pub fn read() -> Option<String> {
    read_from(&std::env::current_dir().ok()?)
}

/// Read the resolved direction document under `root`.
pub fn read_from(root: &Path) -> Option<String> {
    let document = protocol::direction::read(root)?;
    let text = document.text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Persist `text` as the workspace direction at the authoritative path only.
pub fn write(text: &str) -> std::io::Result<()> {
    write_to(&std::env::current_dir().map_err(|_| std::io::Error::other("no working directory"))?, text)
}

/// Persist `text` under `root`, never creating or modifying `.pi/direction.md`.
pub fn write_to(root: &Path, text: &str) -> std::io::Result<()> {
    protocol::direction::write(root, text)
}

/// The workspace's milestone roadmap, parsed through the existing milestone
/// parser from the resolved direction document. A missing, unreadable, or blank
/// document yields no milestones, so every consumer keeps working unchanged.
pub fn read_milestones() -> Option<MilestonePlan> {
    read_milestones_from(&std::env::current_dir().ok()?)
}

/// Parse milestones from the resolved direction document under `root`.
pub fn read_milestones_from(root: &Path) -> Option<MilestonePlan> {
    protocol::milestones::read_from(root)
}

/// The workspace's CURRENT milestone, when its direction document declares one.
pub fn active_milestone() -> Option<Milestone> {
    read_milestones()?.active().cloned()
}

/// A short note naming the workspace's CURRENT milestone and its exit criteria,
/// for injecting into a system prompt or discovery prompt. `None` when the
/// workspace declares no active milestone, so callers keep their current behavior.
pub fn active_milestone_note() -> Option<String> {
    let milestone = active_milestone()?;
    Some(milestone_note(&milestone))
}

fn milestone_note(milestone: &Milestone) -> String {
    let mut note = format!(
        "The workspace's active milestone is \"{}\" (Milestone {}, status CURRENT).",
        milestone.title, milestone.number
    );
    if let Some(criteria) = &milestone.exit_criteria {
        note.push_str(&format!(" Its exit criteria: {criteria}"));
    }
    note
}

pub fn verify_command() -> Option<String> {
    if let Some(command) = crate::settings::workspace_field("verify_command") {
        return Some(command);
    }
    verify_command_from(&std::env::current_dir().ok()?)
}

/// Read Verify Command from the resolved direction document under `root`.
pub fn verify_command_from(root: &Path) -> Option<String> {
    let document = protocol::direction::read(root)?;
    parse_verify_command(&document.text)
}

fn parse_verify_command(document: &str) -> Option<String> {
    let mut lines = document.lines().map(str::trim);
    lines.find(|line| *line == "## Verify Command")?;
    let first = lines.find(|line| !line.is_empty())?;
    let command = if first.starts_with("```") {
        lines
            .take_while(|line| !line.starts_with("```"))
            .collect::<Vec<_>>()
            .join("\n")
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

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "agent-direction-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join(".pi")).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    use std::path::PathBuf;

    #[test]
    fn authoritative_read_write_never_touches_the_legacy_file() {
        let scratch = Scratch::new("write");
        std::fs::write(scratch.0.join(protocol::direction::LEGACY_FILE), "legacy").unwrap();
        std::fs::write(
            scratch.0.join(protocol::direction::AUTHORITATIVE_FILE),
            "# Project Direction\n\n## Verify Command\ncargo test --workspace\n",
        )
        .unwrap();

        assert_eq!(read_from(&scratch.0).unwrap(), "# Project Direction\n\n## Verify Command\ncargo test --workspace");
        assert_eq!(verify_command_from(&scratch.0).as_deref(), Some("cargo test --workspace"));

        write_to(&scratch.0, "updated roadmap").unwrap();
        assert_eq!(read_from(&scratch.0).as_deref(), Some("updated roadmap"));
        assert_eq!(
            std::fs::read_to_string(scratch.0.join(protocol::direction::LEGACY_FILE)).unwrap(),
            "legacy"
        );
    }

    #[test]
    fn legacy_fallback_reads_direction_milestones_and_verify_command() {
        let scratch = Scratch::new("fallback");
        std::fs::write(
            scratch.0.join(protocol::direction::LEGACY_FILE),
            "## Verify Command\ncargo test -p protocol\n\n## Milestones\n### Milestone 1 (CURRENT): Stable UX\nExit criteria: Smoke passes.\n",
        )
        .unwrap();

        assert!(read_from(&scratch.0).unwrap().contains("Stable UX"));
        assert_eq!(verify_command_from(&scratch.0).as_deref(), Some("cargo test -p protocol"));
        let plan = read_milestones_from(&scratch.0).unwrap();
        assert_eq!(plan.active().map(|m| m.title.as_str()), Some("Stable UX"));

        write_to(&scratch.0, "new authoritative document").unwrap();
        assert_eq!(read_from(&scratch.0).as_deref(), Some("new authoritative document"));
        assert!(read_milestones_from(&scratch.0).is_some_and(|plan| plan.milestones.is_empty()));
    }

    #[test]
    fn the_milestone_helpers_never_panic_whatever_the_workspace_holds() {
        let _ = read_milestones();
        let _ = active_milestone();
    }
}
