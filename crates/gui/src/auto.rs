//! The Auto flow: the one standing instruction the window sends when the
//! operator presses **Auto**.
//!
//! An auto turn is framed like the build turn — the agent is asked to *plan* the
//! next step against the workspace direction saved in `PROJECT_DIRECTION.md` and to
//! surface that step through the existing `propose_task` tool, never to edit files
//! on its own. What follows the proposal is the difference: while auto mode is on
//! the window answers the proposal itself, so the accepted step runs in a fresh
//! context without an operator press — the Build→Accept loop — until a failed
//! turn, a cancel, a decision or lack of progress pauses it.
//!
//! When the workspace declares a CURRENT milestone in `PROJECT_DIRECTION.md`, the
//! loop narrows: the only steps proposed must directly advance that milestone,
//! and once its exit criteria are met the loop stops proposing work and asks the
//! operator to confirm advancing to the next milestone instead.

/// The prompt the Auto button sends as one turn.
///
/// It names the direction file the plan must be built against, the tool the step
/// must come through, and the fact that every proposal is accepted and run
/// automatically — so the step must be described precisely enough to stand on its
/// own. The planning turn itself holds off the workspace, exactly as the build
/// turn does: the accepted steps do the work, in fresh contexts.
/// `active_milestone` is the summary of the workspace's CURRENT milestone (title
/// and exit criteria) when `PROJECT_DIRECTION.md` declares one; `None` keeps the
/// prompt exactly as it is for a workspace without a roadmap.
pub fn prompt(active_milestone: Option<&str>) -> String {
    let base = "Run the auto direction loop for this workspace. Read PROJECT_DIRECTION.md; if it is absent, read .pi/direction.md only as a read-only fallback. Inspect the files \
     you need to see what already works. Do not write to the workspace and do not run commands \
     during this planning turn; accepted steps do the work.\n\n\
     If the next step would silently lock in an unsettled one-way-door choice (product scope, \
     language/stack, architecture, data representation, or pivot), STOP and do NOT call \
     propose_task — output 1 Decision block (Decision:, Evidence:, - <label> (Recommended) — <tradeoff>, Rule:) \
     so Auto pauses for the operator.\n\n\
     Otherwise, call propose_task ONCE for the single best next step with a short title and a \
     concrete description that stands on its own (every proposal is accepted and run automatically). \
     Finish with one short summary sentence."
        .to_string();

    match active_milestone {
        Some(milestone) => format!(
            "{base}\n\n\
             The workspace's active milestone is: {milestone}\n\
             The ONLY step you propose must directly advance this CURRENT milestone toward its exit \
             criteria — never unrelated, speculative, or polish work the milestone does not need. \
             Inspect the repo and decide whether the milestone's exit criteria are already satisfied. \
             If they are, do NOT call propose_task: output 1 Decision block asking the operator to \
             confirm advancing to the next milestone (Decision: \"Advance to the next milestone?\", \
             Evidence: the repo evidence that the exit criteria are met, the milestone options, and \
             Rule: one-line priority) so Auto pauses for the operator."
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
    fn the_auto_prompt_plans_against_the_saved_direction_and_surfaces_steps_as_proposals() {
        let prompt = prompt(None);

        assert!(prompt.contains("PROJECT_DIRECTION.md"), "the plan must be framed by the direction file: {prompt}");
        assert!(prompt.contains("propose_task"), "the step must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_auto_prompt_tells_the_agent_its_proposals_run_without_an_operator() {
        let prompt = prompt(None);

        // The window accepts every proposal on its own, so the step has to be
        // described precisely enough to stand on its own.
        assert!(prompt.contains("accepted and run automatically"), "the prompt must say the proposals run without an operator: {prompt}");
        assert!(prompt.contains("stands on its own"), "the prompt must ask for self-contained steps: {prompt}");
    }

    #[test]
    fn the_auto_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt(None);

        // The planning turn changes nothing: the accepted steps do the work, so the
        // turn must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the planning turn must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the planning turn must not run commands: {prompt}");
    }

    #[test]
    fn an_active_milestone_scopes_the_loop_to_advancing_it() {
        let prompt = prompt(Some(MILESTONE));

        assert!(prompt.contains("Structured Milestones & Scope Enforcement"), "the milestone title must be named: {prompt}");
        assert!(prompt.contains("ONLY step you propose must directly advance this CURRENT milestone"), "the prompt must forbid off-milestone work: {prompt}");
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