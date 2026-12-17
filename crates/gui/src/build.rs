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
    "Build the next step for this workspace. Read .pi/direction.md and inspect the files you need \
     to see what already works. Do not write to the workspace and do not run commands during this \
     planning turn; the operator decides what runs.\n\n\
     If the next step would silently lock in an unsettled one-way-door choice (product scope, \
     language/stack, architecture, data representation, or pivot — never naming or minor style), \
     do NOT call propose_task. Write at most one short context sentence and output 1 Decision block \
     (up to 3 only if truly independent):\n\
     Decision: <focused question>\n\
     Evidence: <one short sentence from the repo or direction>\n\
     - <2-5 word label> (Recommended) — <under 20 words: real tradeoff + reversibility>\n\
     - <2-5 word label> — <under 20 words: real tradeoff + reversibility>\n\
     Rule: <one-line priority -> option>\n\n\
     Otherwise, propose exactly ONE complete, observable next step by calling propose_task once \
     with a short title and a concrete description of what to build and verify. Never propose \
     multiple steps at once. Finish with one short summary sentence."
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
