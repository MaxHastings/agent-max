//! The Build flow: the one standing instruction the window sends when the
//! operator presses **Build**.
//!
//! A build turn is framed like any other turn — the agent is asked to *plan* the
//! next step against the workspace direction saved in `.pi/direction.md` and to
//! surface that step through the existing `propose_task` tool, never to edit files
//! on its own. The proposal raises the same Accept/Decline dialog every other
//! proposal does, and Accept runs the step in a fresh context, so work reaches the
//! workspace only after the operator says so.
//!
//! When the workspace declares a CURRENT milestone in `PROJECT_DIRECTION.md`, the
//! prompt narrows further: the only steps proposed must directly advance that
//! milestone, and once its exit criteria are met the turn stops proposing work and
//! asks the operator to confirm advancing to the next milestone instead.

/// The prompt the Build button sends as one turn.
///
/// It names the direction file the plan must be built against, the tool the step
/// must come through, and the hold on changing files until the operator accepts a
/// task — the whole flow is one turn's prompt, so nothing outside `protocol` needs
/// to know the flow exists. `active_milestone` is the summary of the workspace's
/// CURRENT milestone (title and exit criteria) when `PROJECT_DIRECTION.md`
/// declares one; `None` keeps the prompt exactly as it is for a workspace
/// without a roadmap.
pub fn prompt(active_milestone: Option<&str>) -> String {
    let base = "Build the next step for this workspace. Read .pi/direction.md and inspect the files you need \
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
        .to_string();

    match active_milestone {
        Some(milestone) => format!(
            "{base}\n\n\
             The workspace's active milestone is: {milestone}\n\
             The ONLY task you propose must directly advance this CURRENT milestone toward its exit \
             criteria — never unrelated, speculative, or polish work that the milestone does not need. \
             Inspect the repo and decide whether the milestone's exit criteria are already satisfied. \
             If they are, do NOT call propose_task: output 1 Decision block asking the operator to \
             confirm advancing to the next milestone (Decision: \"Advance to the next milestone?\", \
             Evidence: the repo evidence that the exit criteria are met, the milestone options, and \
             Rule: one-line priority)."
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
    fn the_build_prompt_plans_against_the_saved_direction_and_surfaces_steps_as_proposals() {
        let prompt = prompt(None);

        assert!(prompt.contains(".pi/direction.md"), "the plan must be framed by the direction file: {prompt}");
        assert!(prompt.contains("propose_task"), "the step must come through the proposal tool: {prompt}");
    }

    #[test]
    fn the_build_prompt_holds_the_agent_off_the_workspace() {
        let prompt = prompt(None);

        // Nothing is changed until the operator accepts a proposal, so the turn
        // must say so instead of leaving the agent to improvise.
        assert!(prompt.contains("Do not write to the workspace"), "the planning turn must not edit files: {prompt}");
        assert!(prompt.contains("do not run commands"), "the planning turn must not run commands: {prompt}");
    }

    #[test]
    fn an_active_milestone_scopes_the_prompt_to_advancing_it() {
        let prompt = prompt(Some(MILESTONE));

        assert!(prompt.contains("Structured Milestones & Scope Enforcement"), "the milestone title must be named: {prompt}");
        assert!(prompt.contains("ONLY task you propose must directly advance this CURRENT milestone"), "the prompt must forbid off-milestone work: {prompt}");
        assert!(prompt.contains("exit criteria"), "the prompt must point at the milestone's exit criteria: {prompt}");
    }

    #[test]
    fn an_active_milestone_turns_a_finished_milestone_into_an_advance_decision() {
        let prompt = prompt(Some(MILESTONE));

        // When the exit criteria are met the turn must stop proposing work and
        // ask the operator to confirm advancing to the next milestone instead.
        assert!(prompt.contains("Advance to the next milestone?"), "a finished milestone must raise an advance decision: {prompt}");
        assert!(prompt.contains("If they are, do NOT call propose_task"), "the advance decision must replace proposal: {prompt}");
    }

    #[test]
    fn without_a_milestone_the_prompt_keeps_its_current_behavior() {
        let prompt = prompt(None);

        assert!(!prompt.contains("CURRENT milestone"), "a workspace without a roadmap gets no milestone framing: {prompt}");
        assert!(!prompt.contains("Advance to the next milestone?"), "no advance decision without an active milestone: {prompt}");
    }
}