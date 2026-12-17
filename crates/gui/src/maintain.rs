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
    "Maintain this workspace. Inspect existing code for one concrete defect, broken check, \
     dead post-pivot code, bottleneck, or structural friction (missing features belong to Build). \
     Do not write to the workspace and do not run commands during this review; the operator decides \
     what runs.\n\n\
     If the workspace is healthy, say so briefly and stop without calling propose_task.\n\
     If fixing the issue would lock in an unsettled architectural choice, do NOT call propose_task \
     — output 1 Decision block instead (Decision:, Evidence:, - <label> (Recommended) — <tradeoff>, Rule:).\n\
     Otherwise, call propose_task ONCE for the single highest-value fix with a short title and \
     concrete description. Finish with one short summary sentence."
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
