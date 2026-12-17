//! The Build flow: the one standing instruction the window sends when the
//! operator presses **Build**.
//!
//! A build turn is framed like any other turn — the agent is asked to *plan* the
//! next step against the workspace direction saved in `.pi/direction.md` and to
//! surface that step through the existing `propose_task` tool, never to edit files
//! on its own. The proposal raises the same Accept/Decline dialog every other
//! proposal does, and Accept runs the step in a fresh context, so work reaches the
//! workspace only after the operator says so.

/// The prompt the Build button sends as one turn.
///
/// It names the direction file the plan must be built against, the tool the step
/// must come through, and the hold on changing files until the operator accepts a
/// task — the whole flow is one turn's prompt, so nothing outside `protocol` needs
/// to know the flow exists.
pub fn prompt() -> String {
    "Build the next step for this workspace. Read .pi/direction.md and plan against the \
     direction it saves; read the files you need to check what that direction asks for. \
     Surface the work you propose by calling the propose_task tool, one call per step, \
     with a short title and a description of exactly what to build and how it serves the \
     direction. Do not write to the workspace and do not run commands during this planning \
     turn; the operator decides which steps to run. Finish with a short summary of what you \
     proposed."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_prompt_plans_against_the_saved_direction_and_surfaces_steps_as_proposals() {
        let prompt = prompt();

        assert!(prompt.contains(".pi/direction.md"), "the plan must be framed by the direction file: {prompt}");
        assert!(prompt.contains("propose_task"), "the step must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_build_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt();

        // Nothing is changed until the operator accepts a proposal, so the turn
        // must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the planning turn must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the planning turn must not run commands: {prompt}");
    }
}
