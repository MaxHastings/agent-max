//! Structured Decision Card parser and prompt builders for Director-loop forks.
//!
//! Recognizes Pi-Max's executive-brief `Decision:` blocks in assistant output:
//!
//! ```text
//! Decision: <question>
//! Evidence: <one short sentence>
//! - <label> (Recommended) — <tradeoff>
//! - <label> — <tradeoff>
//! Rule: <one-line priority -> option>
//! ```

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionOption {
    pub label: String,
    pub detail: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionFork {
    pub question: String,
    pub evidence: Option<String>,
    pub options: Vec<DecisionOption>,
    pub rule: Option<String>,
}

/// Parse one or more `Decision:` blocks out of an assistant reply.
/// Returns an empty vector when the reply does not contain a well-formed decision fork.
pub fn parse_decisions(text: &str) -> Vec<DecisionFork> {
    let mut forks = Vec::new();
    let mut current: Option<DecisionFork> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Tolerate occasional `<function=Decision:` wrappers from quantized local models.
        let cleaned = line
            .strip_prefix("<function=")
            .unwrap_or(line)
            .trim_start_matches("**")
            .trim_end_matches("**")
            .trim();

        if let Some(rest) = strip_ci_prefix(cleaned, "decision:") {
            if let Some(prev) = current.take() {
                if !prev.options.is_empty() {
                    forks.push(prev);
                }
            }
            let question = rest.trim().to_string();
            if !question.is_empty() {
                current = Some(DecisionFork {
                    question,
                    evidence: None,
                    options: Vec::new(),
                    rule: None,
                });
            }
            continue;
        }

        let Some(fork) = current.as_mut() else {
            continue;
        };

        if let Some(rest) = strip_ci_prefix(cleaned, "evidence:") {
            let ev = rest.trim();
            if !ev.is_empty() {
                fork.evidence = Some(ev.to_string());
            }
            continue;
        }

        if let Some(rest) = strip_ci_prefix(cleaned, "rule of thumb:")
            .or_else(|| strip_ci_prefix(cleaned, "rule:"))
        {
            let r = rest.trim();
            if !r.is_empty() {
                fork.rule = Some(r.to_string());
            }
            continue;
        }

        if let Some(bullet) = cleaned
            .strip_prefix("- ")
            .or_else(|| cleaned.strip_prefix("* "))
        {
            if let Some(opt) = parse_option(bullet) {
                fork.options.push(opt);
            }
        }
    }

    if let Some(last) = current {
        if !last.options.is_empty() {
            forks.push(last);
        }
    }

    forks
}

/// Convert parsed decision forks into a JSON array for the `WKWebView` Decision Card UI.
pub fn forks_to_json(forks: &[DecisionFork]) -> Value {
    Value::Array(
        forks
            .iter()
            .map(|f| {
                json!({
                    "question": f.question,
                    "evidence": f.evidence,
                    "rule": f.rule,
                    "options": f.options.iter().map(|o| json!({
                        "label": o.label,
                        "detail": o.detail,
                        "recommended": o.recommended,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// Format the user's chosen answers into a crisp follow-up prompt.
pub fn format_decision_reply(answers: &[(String, String)]) -> String {
    let mut out = String::from("Decisions:\n");
    for (q, a) in answers {
        out.push_str(&format!("- {q} → {a}\n"));
    }
    out.push_str("\nProceed with the next step via propose_task based on these choices.");
    out
}

/// The focused question the Build bootstrap roadmap Decision Card leads with.
pub const ROADMAP_QUESTION: &str = "Approve a milestone roadmap for this workspace?";

/// True when a decision answer question is the Build bootstrap's roadmap approval
/// question — the decision whose approved follow-up must persist the roadmap into
/// `PROJECT_DIRECTION.md` instead of proceeding generically.
pub fn is_roadmap_question(question: &str) -> bool {
    question.trim().to_ascii_lowercase().starts_with(&ROADMAP_QUESTION.to_ascii_lowercase())
}

/// Format the follow-up prompt for an approved roadmap Decision Card.
///
/// Unlike [`format_decision_reply`], the generic "propose the next step" reply is
/// useless here: a discovery turn can only propose, so the approved roadmap would
/// never be persisted. This prompt settles the roadmap text and asks the agent to
/// surface exactly ONE task via `propose_task` whose description writes the chosen
/// roadmap into `PROJECT_DIRECTION.md` at the workspace root using the
/// `### Milestone N (STATUS): Title` shape `protocol::milestones::parse` accepts,
/// so later Build turns lock onto the CURRENT milestone.
pub fn roadmap_followup(question: &str, answer: &str) -> String {
    format!(
        "Roadmap decision: {question} → {answer}\n\n\
         If the answer declines or defers this roadmap, acknowledge it and stop without calling propose_task. \
         Only for an approved roadmap, proceed as follows. Settle the final roadmap text from \
         the decision above — 3–5 ordered milestones under a \"## Milestones\" section, using \
         \"### Milestone N (STATUS): Title\" headings where STATUS is CURRENT, UPCOMING, or DONE, \
         milestone 1 marked CURRENT, and each milestone carrying an \"Exit criteria:\" line, so \
         `protocol::milestones::parse` accepts every heading.\n\n\
         Then immediately call propose_task exactly ONCE with the single task that advances \
         Milestone 1 by persisting the roadmap: its description must tell the approved task to \
         create or append the \"## Milestones\" section in PROJECT_DIRECTION.md at the workspace root, \
         writing the chosen roadmap in the heading shape above while preserving the rest of any \
         existing PROJECT_DIRECTION.md content, so later Build turns lock onto the CURRENT milestone. \
         Do not write to the workspace or run commands during this planning turn."
    )
}

/// The question the Build/Maintain/Auto Decision Cards lead with once the
/// CURRENT milestone's exit criteria are met.
pub const ADVANCE_QUESTION: &str = "Advance to the next milestone?";

/// True when a decision answer question is the milestone advance question —
/// the decision whose approved follow-up must persist the advance into
/// `PROJECT_DIRECTION.md` instead of proceeding generically.
pub fn is_advance_question(question: &str) -> bool {
    question.trim().to_ascii_lowercase().starts_with(&ADVANCE_QUESTION.to_ascii_lowercase())
}

/// Format the follow-up prompt for an approved "Advance to the next milestone?"
/// Decision Card.
///
/// Like [`roadmap_followup`], the generic [`format_decision_reply`] is useless here:
/// approving the advance changes which milestone is CURRENT, so without a concrete
/// persistence task later Build/Maintain/Auto turns would stay locked to a finished
/// milestone. This prompt asks the agent to surface exactly ONE task via
/// `propose_task` whose description rewrites only the two status keywords inside
/// `### Milestone N (STATUS): Title` headings — marking the milestone just
/// completed DONE and the next one in document order CURRENT — so every heading
/// keeps the shape `protocol::milestones::parse` accepts and later turns lock onto
/// the newly CURRENT milestone.
pub fn advance_followup(question: &str, answer: &str) -> String {
    format!(
        "Advance decision: {question} → {answer}\n\n\
         If the answer declines, defers or questions advancement, stay on the current milestone and stop \
         without calling propose_task. Only if the operator chose to advance, proceed as follows: the milestone whose exit \
         criteria are met is finished, and the next milestone in document order becomes \
         CURRENT. Settle which two milestones flip from the decision above.\n\n\
         Then immediately call propose_task exactly ONCE with the single task that persists \
         the advance: its description must tell the approved task to edit PROJECT_DIRECTION.md \
         at the workspace root, rewriting ONLY the two status keywords inside the \
         \"### Milestone N (STATUS): Title\" headings — marking the milestone just completed \
         DONE and the next milestone in document order CURRENT — preserving every title, every \
         \"Exit criteria:\" line, and the rest of the file, so `protocol::milestones::parse` \
         still accepts every heading and later Build/Maintain/Auto turns lock onto the newly \
         CURRENT milestone. Do not write to the workspace or run commands during this planning turn."
    )
}

/// Format a 1-click "Dig deeper" prompt for one decision fork.
pub fn dig_deeper_prompt(question: &str) -> String {
    format!(
        "Dig deeper on this decision without changing any files: {question}\n\
         Explain the concrete long-term consequences and reversibility of each option in 3-5 short bullets, \
         then restate the Decision block cleanly."
    )
}

/// Format a "Let Pi decide" prompt.
pub fn let_pi_decide_prompt(questions: &[String]) -> String {
    if questions.is_empty() {
        return "Choose the cleanest reversible option and propose the next step via propose_task.".to_string();
    }
    format!(
        "Choose the cleanest, most reversible option for each open decision ({}) and immediately propose the next step via propose_task.",
        questions.join("; ")
    )
}

fn strip_ci_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn parse_option(bullet: &str) -> Option<DecisionOption> {
    let trimmed = bullet.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (head, detail) = if let Some((h, d)) = trimmed.split_once(" — ") {
        (h.trim(), d.trim().to_string())
    } else if let Some((h, d)) = trimmed.split_once(" -- ") {
        (h.trim(), d.trim().to_string())
    } else if let Some((h, d)) = trimmed.split_once(" - ") {
        (h.trim(), d.trim().to_string())
    } else {
        (trimmed, String::new())
    };

    let recommended = head.to_ascii_lowercase().contains("(recommended)");
    let label = head
        .replace("(Recommended)", "")
        .replace("(recommended)", "")
        .trim()
        .trim_matches('*')
        .trim()
        .to_string();
    if label.is_empty() {
        return None;
    }
    Some(DecisionOption { label, detail, recommended })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_question_decision_blocks_with_rule_and_evidence() {
        let reply = "\
Decision: What is the review view's source of truth?
Evidence: Only per-write diffs exist today.
- Git worktree review (Recommended) — sees new files and external edits; cheap to reverse.
- Extend write-time diffs — misses external edits; silently wrong for daily use.
Rule: Use git CLI behind one module so gix can replace it later.

Decision: Where should Settings live?
- Modal dialog (Recommended) — keeps the main canvas calm.
- Permanent bottom bar — wastes vertical space.
";
        let forks = parse_decisions(reply);
        assert_eq!(forks.len(), 2);
        assert_eq!(forks[0].question, "What is the review view's source of truth?");
        assert_eq!(forks[0].evidence.as_deref(), Some("Only per-write diffs exist today."));
        assert_eq!(forks[0].options.len(), 2);
        assert!(forks[0].options[0].recommended);
        assert_eq!(forks[0].options[0].label, "Git worktree review");
        assert!(forks[0].rule.as_deref().unwrap().contains("git CLI"));
        assert_eq!(forks[1].options.len(), 2);
    }

    #[test]
    fn handles_multibyte_utf8_lines_without_panicking() {
        let reply = "✅ Done!\n• —→ multi-byte line\n🎯 **Goal** met\n";
        assert!(parse_decisions(reply).is_empty());
    }

    #[test]
    fn the_roadmap_followup_names_the_target_file_and_the_parsed_heading_shape() {
        let followup = roadmap_followup("Approve a milestone roadmap for this workspace?", "3-stage roadmap, Option B");

        assert!(
            followup.contains("PROJECT_DIRECTION.md"),
            "the follow-up must persist the roadmap to PROJECT_DIRECTION.md: {followup}"
        );
        assert!(
            followup.contains("## Milestones"),
            "the follow-up must name the section the approved task writes: {followup}"
        );
        assert!(
            followup.contains("### Milestone N (STATUS): Title"),
            "the follow-up must name the heading shape protocol::milestones::parse accepts: {followup}"
        );
        assert!(
            followup.contains("protocol::milestones::parse"),
            "the follow-up must point at the parser that judges the shape: {followup}"
        );
    }

    #[test]
    fn the_roadmap_followup_marks_milestone_1_current_with_exit_criteria() {
        let followup = roadmap_followup("Approve a milestone roadmap for this workspace?", "3-stage roadmap");

        assert!(
            followup.contains("CURRENT"),
            "milestone 1 must be marked CURRENT so later Build turns lock onto it: {followup}"
        );
        assert!(
            followup.contains("UPCOMING") && followup.contains("DONE"),
            "every status keyword the parser accepts must be named: {followup}"
        );
        assert!(
            followup.contains("Exit criteria:"),
            "every milestone must carry exit criteria: {followup}"
        );
    }

    #[test]
    fn the_roadmap_followup_preserves_existing_content_and_scopes_the_task_to_milestone_1() {
        let followup = roadmap_followup("Approve a milestone roadmap for this workspace?", "3-stage roadmap");

        assert!(
            followup.contains("preserving the rest of any existing PROJECT_DIRECTION.md content"),
            "the approved task must not clobber existing direction content: {followup}"
        );
        assert!(
            followup.contains("propose_task exactly ONCE"),
            "the follow-up must surface exactly one task: {followup}"
        );
        assert!(
            followup.contains("Milestone 1"),
            "the proposed task must be the single task advancing Milestone 1: {followup}"
        );
        assert!(
            followup.contains("Do not write to the workspace or run commands during this planning turn"),
            "the follow-up turn stays read-only discovery: {followup}"
        );
        assert!(
            followup.contains("Roadmap decision: Approve a milestone roadmap for this workspace? → 3-stage roadmap"),
            "the approved answer must lead the follow-up: {followup}"
        );
    }

    #[test]
    fn the_advance_detection_matches_only_the_advance_question() {
        assert!(is_advance_question(ADVANCE_QUESTION));
        // Detection is tolerant of case and surrounding whitespace, but nothing else.
        assert!(is_advance_question("  advance to the NEXT milestone?  "));

        assert!(
            !is_advance_question("Approve a milestone roadmap for this workspace?"),
            "the roadmap question must not match the advance follow-up"
        );
        assert!(
            !is_advance_question("What is the review view's source of truth?"),
            "ordinary decisions must keep the generic follow-up"
        );
        assert!(
            !is_advance_question(""),
            "an empty question never matches"
        );
    }

    #[test]
    fn the_advance_followup_names_the_target_file_and_the_status_flip() {
        let followup = advance_followup("Advance to the next milestone?", "Advance to Milestone 2");

        assert!(
            followup.contains("PROJECT_DIRECTION.md"),
            "the follow-up must persist the advance to PROJECT_DIRECTION.md: {followup}"
        );
        assert!(
            followup.contains("DONE"),
            "the finished milestone must be marked DONE: {followup}"
        );
        assert!(
            followup.contains("CURRENT"),
            "the next milestone must be marked CURRENT so later turns lock onto it: {followup}"
        );
        assert!(
            followup.contains("### Milestone N (STATUS): Title"),
            "the follow-up must name the heading shape protocol::milestones::parse accepts: {followup}"
        );
        assert!(
            followup.contains("protocol::milestones::parse"),
            "the follow-up must point at the parser that judges the shape: {followup}"
        );
    }

    #[test]
    fn the_advance_followup_preserves_titles_and_scopes_the_task_to_one_edit() {
        let followup = advance_followup("Advance to the next milestone?", "Advance to Milestone 2");

        assert!(
            followup.contains("rewriting ONLY the two status keywords"),
            "only the two status keywords may change inside the headings: {followup}"
        );
        assert!(
            followup.contains("preserving every title"),
            "the approved task must preserve milestone titles: {followup}"
        );
        assert!(
            followup.contains("propose_task exactly ONCE"),
            "the follow-up must surface exactly one task: {followup}"
        );
        assert!(
            followup.contains("Do not write to the workspace or run commands during this planning turn"),
            "the follow-up turn stays read-only discovery: {followup}"
        );
        assert!(
            followup.contains("Advance decision: Advance to the next milestone? → Advance to Milestone 2"),
            "the approved answer must lead the follow-up: {followup}"
        );
    }

    #[test]
    fn a_deferred_decision_is_not_framed_as_approval() {
        for prompt in [advance_followup(ADVANCE_QUESTION, "Stay here"), roadmap_followup(ROADMAP_QUESTION, "Later")] {
            assert!(prompt.contains("without calling propose_task"));
            assert!(!prompt.contains("The operator approved"));
        }
    }

    #[test]
    fn ordinary_decision_replies_keep_their_generic_discovery_followup() {
        let reply = format_decision_reply(&[(
            "Where should Settings live?".to_string(),
            "Modal dialog".to_string(),
        )]);

        assert!(reply.contains("- Where should Settings live? → Modal dialog"));
        assert!(reply.contains("Proceed with the next step via propose_task"));
        assert!(
            !reply.contains("PROJECT_DIRECTION.md"),
            "ordinary decisions must not acquire roadmap persistence wording: {reply}"
        );
        assert!(
            !reply.contains("### Milestone"),
            "ordinary decisions must not acquire milestone heading wording: {reply}"
        );
    }
}
