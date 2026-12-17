//! Structured milestone parsing for a workspace's `PROJECT_DIRECTION.md`.
//!
//! A workspace may declare an ordered milestone roadmap under a `## Milestones`
//! section: `### Milestone N (STATUS): Title` headings where STATUS is `CURRENT`,
//! `UPCOMING`, or `DONE`, and each milestone may carry an `Exit criteria:` line.
//! This module is pure logic — parse text, find the active milestone — so both
//! the agent process (system-prompt seeding) and the window (discovery prompts)
//! share exactly one parser. Missing file, blank file, and malformed or
//! contradictory content all degrade to "no milestones" instead of failing.

use std::path::Path;

/// The status of one milestone in a workspace's roadmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MilestoneStatus {
    /// The milestone the agent is currently working toward.
    Current,
    /// A later milestone, not yet started.
    Upcoming,
    /// A milestone already completed.
    Done,
}

impl MilestoneStatus {
    /// The status keyword as it appears in a `### Milestone N (STATUS): Title` heading.
    pub fn as_str(&self) -> &'static str {
        match self {
            MilestoneStatus::Current => "CURRENT",
            MilestoneStatus::Upcoming => "UPCOMING",
            MilestoneStatus::Done => "DONE",
        }
    }
}

/// One milestone in the roadmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Milestone {
    /// The milestone number from the heading (`### Milestone 1 ...` → `1`).
    pub number: u32,
    /// The milestone status parsed from the heading.
    pub status: MilestoneStatus,
    /// The milestone title after the colon in the heading, trimmed.
    pub title: String,
    /// The milestone's `Exit criteria:` line, trimmed, when the section carries one.
    pub exit_criteria: Option<String>,
}

/// The ordered milestone roadmap parsed from a direction document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MilestonePlan {
    /// Milestones in the order their headings appear in the document.
    pub milestones: Vec<Milestone>,
}

impl MilestonePlan {
    /// The CURRENT milestone: the first heading marked `CURRENT`. A document
    /// marking several milestones `CURRENT` still yields the first one — the
    /// roadmap stays usable instead of failing on the contradiction.
    pub fn active(&self) -> Option<&Milestone> {
        self.milestones
            .iter()
            .find(|milestone| milestone.status == MilestoneStatus::Current)
    }

    /// The first milestone after `active` in document order, for advancing.
    pub fn next(&self) -> Option<&Milestone> {
        let active = self.active()?;
        self.milestones
            .iter()
            .find(|milestone| milestone.number > active.number)
    }
}

/// Parse a direction document's text into a milestone roadmap.
///
/// Tolerant by construction: text without a `## Milestones` section, headings
/// that do not match the `### Milestone N (STATUS): Title` shape, unknown
/// statuses, and blank documents all parse to milestones that were actually
/// found — never an error. Heading text outside the `## Milestones` section
/// (including later `##` sections) is ignored.
pub fn parse(document: &str) -> MilestonePlan {
    let mut plan = MilestonePlan::default();
    let mut in_milestones = false;
    // The milestone currently under assembly: its exit criteria line, when the
    // section carries one, is appended as it is read.
    let mut current: Option<Milestone> = None;
    let mut exit_criteria: Option<String> = None;

    for line in document.lines() {
        let trimmed = line.trim_end();

        if let Some(heading) = trimmed.strip_prefix("## ") {
            // Any level-2 heading ends the Milestones section; re-entering it is
            // supported so a second `## Milestones` section still parses.
            in_milestones = heading.trim() == "Milestones";
            if !in_milestones {
                flush(&mut plan, current.take(), exit_criteria.take());
            }
            continue;
        }

        if !in_milestones {
            continue;
        }

        if let Some(heading) = trimmed.strip_prefix("### ") {
            flush(&mut plan, current.take(), exit_criteria.take());
            if let Some(milestone) = parse_heading(heading) {
                current = Some(milestone);
            }
            continue;
        }

        // An `Exit criteria:` line belongs to the milestone under assembly.
        if let Some(rest) = trimmed.strip_prefix("Exit criteria:") {
            let criteria = rest.trim();
            if let Some(slot) = &mut exit_criteria {
                if !criteria.is_empty() {
                    slot.push(' ');
                    slot.push_str(criteria);
                }
            } else if !criteria.is_empty() {
                exit_criteria = Some(criteria.to_string());
            }
        }
    }

    flush(&mut plan, current.take(), exit_criteria.take());
    plan
}

/// Read and parse `PROJECT_DIRECTION.md` under `root`, tolerating a missing,
/// unreadable, or blank file as "no milestones".
pub fn read_from(root: &Path) -> Option<MilestonePlan> {
    let contents = std::fs::read_to_string(root.join("PROJECT_DIRECTION.md")).ok()?;
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(parse(trimmed))
}

/// Append one assembled milestone to the plan when it carries a parseable shape.
fn flush(plan: &mut MilestonePlan, milestone: Option<Milestone>, exit_criteria: Option<String>) {
    if let Some(mut milestone) = milestone {
        milestone.exit_criteria = exit_criteria;
        plan.milestones.push(milestone);
    }
}

/// Parse one `### ` heading body into a milestone, or `None` when it does not
/// match `Milestone N (STATUS): Title` with a known status and a non-empty title.
fn parse_heading(heading: &str) -> Option<Milestone> {
    let heading = heading.trim();
    let rest = heading.strip_prefix("Milestone ")?;

    let (number, rest) = rest.split_once(' ')?;
    let number: u32 = number.trim().parse().ok()?;

    let rest = rest.trim();
    let rest = rest.strip_prefix('(')?;
    let (status, rest) = rest.split_once(')')?;

    let status = match status.trim() {
        "CURRENT" => MilestoneStatus::Current,
        "UPCOMING" => MilestoneStatus::Upcoming,
        "DONE" => MilestoneStatus::Done,
        _ => return None,
    };

    let title = rest.trim().strip_prefix(':')?.trim().to_string();
    if title.is_empty() {
        return None;
    }

    Some(Milestone { number, status, title, exit_criteria: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = "# Project Direction\n\n## Goal\nMake the harness a daily driver.\n\n\
## Milestones\n\n\
### Milestone 1 (CURRENT): Structured Milestones\nExit criteria: Opening any repo with Milestones \
keeps Build focused on the active milestone.\n\n\
### Milestone 2 (UPCOMING): Verification Gate\nExit criteria: A failing verify blocks auto-commit.\n\n\
### Milestone 3 (UPCOMING): Roadmap Planner\n\n\
### Milestone 4 (DONE): Bootstrap\n";

    #[test]
    fn a_full_roadmap_parses_in_order_with_statuses_and_exit_criteria() {
        let plan = parse(DOCUMENT);

        assert_eq!(
            plan.milestones.len(),
            4,
            "every milestone heading should parse, got {:?}",
            plan.milestones
        );
        assert_eq!(plan.milestones[0].number, 1);
        assert_eq!(plan.milestones[0].status, MilestoneStatus::Current);
        assert_eq!(plan.milestones[0].title, "Structured Milestones");
        assert_eq!(
            plan.milestones[0].exit_criteria.as_deref(),
            Some("Opening any repo with Milestones keeps Build focused on the active milestone.")
        );
        assert_eq!(plan.milestones[1].status, MilestoneStatus::Upcoming);
        assert_eq!(plan.milestones[2].exit_criteria, None, "a milestone without criteria carries none");
        assert_eq!(plan.milestones[3].status, MilestoneStatus::Done);
    }

    #[test]
    fn the_active_milestone_is_the_current_one_and_next_follows_it() {
        let plan = parse(DOCUMENT);

        assert_eq!(plan.active().map(|m| m.title.as_str()), Some("Structured Milestones"));
        assert_eq!(plan.next().map(|m| m.number), Some(2));
    }

    #[test]
    fn a_document_without_a_milestones_section_has_no_milestones() {
        let plan = parse("# Direction\n\n## Goal\nJust a goal, no roadmap.\n\n### Milestone 1 (CURRENT): Ignored\n");
        assert!(plan.milestones.is_empty());
        assert!(plan.active().is_none());
    }

    #[test]
    fn a_blank_document_has_no_milestones() {
        assert!(parse("").milestones.is_empty());
        assert!(parse("   \n\n  ").milestones.is_empty());
    }

    #[test]
    fn several_current_milestones_pick_the_first_without_failing() {
        let document = "## Milestones\n\n\
            ### Milestone 1 (CURRENT): First active\n\
            ### Milestone 2 (CURRENT): Second active\n\
            ### Milestone 3 (UPCOMING): Later\n";
        let plan = parse(document);

        assert_eq!(plan.milestones.len(), 3);
        assert_eq!(plan.active().map(|m| m.number), Some(1), "the first CURRENT wins");
        assert_eq!(plan.active().map(|m| m.title.as_str()), Some("First active"));
    }

    #[test]
    fn malformed_headings_are_skipped_without_dropping_the_rest() {
        let document = "## Milestones\n\n\
            ### Milestone (CURRENT): No number\n\
            ### Milestone 2 (LATER): Unknown status\n\
            ### Milestone 3 (CURRENT):\n\
            ### Milestone 4 (UPCOMING): Good title\n";
        let plan = parse(document);

        assert_eq!(plan.milestones.len(), 1, "only the well-formed heading parses, got {:?}", plan.milestones);
        assert_eq!(plan.milestones[0].number, 4);
        assert!(plan.active().is_none(), "no CURRENT survived the malformed headings");
    }

    #[test]
    fn a_milestones_section_inside_the_document_stops_at_the_next_section() {
        let document = "## Milestones\n\n### Milestone 1 (CURRENT): Active\n\n\
            ## Other\n\n### Milestone 2 (UPCOMING): Not part of the roadmap\n";
        let plan = parse(document);

        assert_eq!(plan.milestones.len(), 1);
        assert_eq!(plan.milestones[0].number, 1);
    }

    #[test]
    fn exit_criteria_lines_under_a_milestone_attach_to_it() {
        let document = "## Milestones\n\n\
            ### Milestone 1 (CURRENT): Active\nExit criteria: tests pass.\nMore prose stays out.\n\n\
            ### Milestone 2 (UPCOMING): Later\n";
        let plan = parse(document);

        assert_eq!(
            plan.milestones[0].exit_criteria.as_deref(),
            Some("tests pass."),
            "only the Exit criteria line attaches, not surrounding prose"
        );
        assert_eq!(plan.milestones[1].exit_criteria, None);
    }

    #[test]
    fn reading_a_missing_or_blank_file_yields_no_milestones() {
        let dir = std::env::temp_dir().join(format!("protocol-milestones-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");

        assert!(read_from(&dir).is_none(), "a missing file is not an error");

        std::fs::write(dir.join("PROJECT_DIRECTION.md"), "   \n").expect("write blank file");
        assert!(read_from(&dir).is_none(), "a blank file carries no milestones");

        std::fs::write(dir.join("PROJECT_DIRECTION.md"), DOCUMENT).expect("write document");
        let plan = read_from(&dir).expect("the document should parse");
        assert_eq!(plan.active().map(|m| m.number), Some(1));

        std::fs::remove_dir_all(&dir).ok();
    }
}