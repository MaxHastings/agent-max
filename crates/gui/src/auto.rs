//! The Auto flow: the one standing instruction the window sends when the
//! operator presses **Auto**.
//!
//! An auto turn is framed like the build turn — the agent is asked to *plan* the
//! next step against the workspace direction saved in `.pi/direction.md` and to
//! surface that step through the existing `propose_task` tool, never to edit files
//! on its own. What follows the proposal is the difference: while auto mode is on
//! the window answers the proposal itself, so the accepted step runs in a fresh
//! context without an operator press — the Build→Accept loop — until a failed
//! turn, a cancel, or a workspace switch pauses it.

/// The prompt the Auto button sends as one turn.
///
/// It names the direction file the plan must be built against, the tool the step
/// must come through, and the fact that every proposal is accepted and run
/// automatically — so the step must be described precisely enough to stand on its
/// own. The planning turn itself holds off the workspace, exactly as the build
/// turn does: the accepted steps do the work, in fresh contexts.
pub fn prompt() -> String {
    "Run the auto direction loop for this workspace. Read .pi/direction.md and inspect the files \
     you need to see what already works. Do not write to the workspace and do not run commands \
     during this planning turn; accepted steps do the work.\n\n\
     If the next step would silently lock in an unsettled one-way-door choice (product scope, \
     language/stack, architecture, data representation, or pivot), STOP and do NOT call \
     propose_task — output 1 Decision block (Decision:, Evidence:, - <label> (Recommended) — <tradeoff>, Rule:) \
     so Auto pauses for the operator.\n\n\
     Otherwise, call propose_task ONCE for the single best next step with a short title and a \
     concrete description that stands on its own (every proposal is accepted and run automatically). \
     Finish with one short summary sentence."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_auto_prompt_plans_against_the_saved_direction_and_surfaces_steps_as_proposals() {
        let prompt = prompt();

        assert!(prompt.contains(".pi/direction.md"), "the plan must be framed by the direction file: {prompt}");
        assert!(prompt.contains("propose_task"), "the step must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_auto_prompt_tells_the_agent_its_proposals_run_without_an_operator() {
        let prompt = prompt();

        // The window accepts every proposal on its own, so the step has to be
        // described precisely enough to stand on its own.
        assert!(prompt.contains("accepted and run automatically"), "the prompt must say the proposals run without an operator: {prompt}");
        assert!(prompt.contains("stands on its own"), "the prompt must ask for self-contained steps: {prompt}");
    }

    #[test]
    fn the_auto_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt();

        // The planning turn changes nothing: the accepted steps do the work, so the
        // turn must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the planning turn must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the planning turn must not run commands: {prompt}");
    }
}
