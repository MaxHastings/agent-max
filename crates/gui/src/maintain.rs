//! The Maintain flow: the one standing instruction the window sends when the
//! operator presses **Maintain**.
//!
//! A maintain turn is framed like any other turn — the agent is asked to *review*
//! the workspace and to surface what it found through the existing `propose_task`
//! tool, never to edit files on its own. The proposal raises the same
//! Accept/Decline dialog every other proposal does, and Accept runs the task in a
//! fresh context, so a fix reaches the workspace only after the operator says so.
//!
//! When the workspace declares a CURRENT milestone in `PROJECT_DIRECTION.md`, the
//! review narrows: any fix proposed must serve the active milestone, and once its
//! exit criteria are met the turn stops proposing work and asks the operator to
//! confirm advancing to the next milestone instead.

/// The prompt the Maintain button sends as one turn.
///
/// It names the review, the tool the findings must come through, and the hold on
/// changing files until the operator accepts a task — the whole flow is one turn's
/// prompt, so nothing outside `protocol` needs to know the flow exists.
/// `active_milestone` is the summary of the workspace's CURRENT milestone (title
/// and exit criteria) when `PROJECT_DIRECTION.md` declares one; `None` keeps the
/// prompt exactly as it is for a workspace without a roadmap.
pub fn prompt(active_milestone: Option<&str>) -> String {
    let base = "Maintain this workspace. Read PROJECT_DIRECTION.md; if it is absent, read .pi/direction.md only as a read-only fallback. Inspect existing code for one concrete defect, broken check, \
     dead post-pivot code, bottleneck, or structural friction (missing features belong to Build). \
     Do not write to the workspace and do not run commands during this review; the operator decides \
     what runs.\n\n\
     Inspect the Verify Command and UI smoke coverage. Include real user-flow checks in the proposed fix so the harness runs them on approval. \
     If the workspace is healthy, say so briefly and stop without calling propose_task.\n\
     If fixing the issue would lock in an unsettled architectural choice, do NOT call propose_task \
     — output 1 Decision block instead (Decision:, Evidence:, - <label> (Recommended) — <tradeoff>, Rule:).\n\
     Otherwise, call propose_task ONCE for the single highest-value fix with a short title and \
     concrete description. Finish with one short summary sentence."
        .to_string();

    match active_milestone {
        Some(milestone) => format!(
            "{base}\n\n\
             The workspace's active milestone is: {milestone}\n\
             Any fix you propose must directly serve this CURRENT milestone — do not propose fixes to \
             code the milestone does not touch. Inspect the repo and decide whether the milestone's \
             exit criteria are already satisfied. If they are, do NOT call propose_task: output 1 \
             Decision block asking the operator to confirm advancing to the next milestone \
             (Decision: \"Advance to the next milestone?\", Evidence: the repo evidence that the exit \
             criteria are met, the milestone options, and Rule: one-line priority)."
        ),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MILESTONE: &str = "\"Structured Milestones & Scope Enforcement\" (Milestone 1, CURRENT). \
     Its exit criteria: Opening any repo with Milestones keeps Build laser-focused on the active milestone.";

    #[test]
    fn the_maintain_prompt_asks_for_a_review_and_surfaces_fixes_as_proposals() {
        let prompt = prompt(None);

        assert!(prompt.contains("Maintain this workspace"), "missing the maintain framing: {prompt}");
        assert!(prompt.contains("PROJECT_DIRECTION.md"), "the review must name the authoritative direction file: {prompt}");
        assert!(prompt.contains("propose_task"), "fixes must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_maintain_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt(None);

        // Nothing is changed until the operator accepts a proposal, so the turn
        // must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the review must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the review must not run commands: {prompt}");
    }

    #[test]
    fn an_active_milestone_scopes_the_review_to_serving_it() {
        let prompt = prompt(Some(MILESTONE));

        assert!(prompt.contains("Structured Milestones & Scope Enforcement"), "the milestone title must be named: {prompt}");
        assert!(prompt.contains("must directly serve this CURRENT milestone"), "the review must serve the active milestone: {prompt}");
        assert!(prompt.contains("exit criteria"), "the prompt must point at the milestone's exit criteria: {prompt}");
    }

    #[test]
    fn an_active_milestone_turns_a_finished_milestone_into_an_advance_decision() {
        let prompt = prompt(Some(MILESTONE));

        // When the exit criteria are met the turn must stop proposing work and
        // ask the operator to confirm advancing to the next milestone instead.
        assert!(prompt.contains("Advance to the next milestone?"), "a finished milestone must raise an advance decision: {prompt}");
        assert!(prompt.contains("do NOT call propose_task"), "the advance decision must replace proposal: {prompt}");
    }

    #[test]
    fn without_a_milestone_the_prompt_keeps_its_current_behavior() {
        let prompt = prompt(None);

        assert!(!prompt.contains("CURRENT milestone"), "a workspace without a roadmap gets no milestone framing: {prompt}");
        assert!(!prompt.contains("Advance to the next milestone?"), "no advance decision without an active milestone: {prompt}");
    }
}