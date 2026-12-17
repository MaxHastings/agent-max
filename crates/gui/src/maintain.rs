//! The Maintain flow: the one standing instruction the window sends when the
//! operator presses **Maintain**.
//!
//! A maintain turn is framed like any other turn — the agent is asked to *review*
//! the workspace and to surface what it found through the existing `propose_task`
//! tool, never to edit files on its own. The proposal raises the same
//! Accept/Decline dialog every other proposal does, and Accept runs the task in a
//! fresh context, so a fix reaches the workspace only after the operator says so.

/// The prompt the Maintain button sends as one turn.
///
/// It names the review, the tool the findings must come through, and the hold on
/// changing files until the operator accepts a task — the whole flow is one turn's
/// prompt, so nothing outside `protocol` needs to know the flow exists.
pub fn prompt() -> String {
    "Maintain this workspace. Review what is here: read the files you need to check, \
     and look for defects, broken or stale references, and inconsistencies. \
     Surface every fix you find by calling the propose_task tool, one call per fix, \
     with a short title and a description of exactly what to change. \
     Do not write to the workspace and do not run commands during this review; \
     the operator decides which fixes to run. \
     Finish with a short summary of what you found."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_maintain_prompt_asks_for_a_review_and_surfaces_fixes_as_proposals() {
        let prompt = prompt();

        assert!(prompt.contains("Maintain this workspace"), "missing the maintain framing: {prompt}");
        assert!(prompt.contains("propose_task"), "fixes must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_maintain_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt();

        // Nothing is changed until the operator accepts a proposal, so the turn
        // must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the review must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the review must not run commands: {prompt}");
    }
}
