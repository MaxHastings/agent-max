//! The Build flow: the one standing instruction the window sends when the
//! operator presses **Build**.
//!
//! A build turn is framed like any other turn — the agent is asked to *plan* the
//! next step against the workspace direction saved in `PROJECT_DIRECTION.md` and to
//! surface that step through the existing `propose_task` tool, never to edit files
//! on its own. The proposal raises the same Accept/Decline dialog every other
//! proposal does, and Accept runs the step in a fresh context, so work reaches the
//! workspace only after the operator says so.
//!
//! When the workspace declares a CURRENT milestone in `PROJECT_DIRECTION.md`, the
//! prompt narrows further: the only steps proposed must directly advance that
//! milestone, and once its exit criteria are met the turn stops proposing work and
//! asks the operator to confirm advancing to the next milestone instead.
//!
//! When the workspace declares no milestones yet, the prompt bootstraps instead:
//! the agent proposes ONE task whose title and description carry an ordered 3–5
//! stage milestone roadmap, and accepting that task writes it into
//! `PROJECT_DIRECTION.md` so later Build turns lock onto the CURRENT milestone.

pub const BOOTSTRAP_TITLE: &str = "Approve project direction";

/// First Build with no roadmap asks consequential choices, not a task yet.
pub fn bootstrap_prompt(direction: &str) -> String {
    format!("Build the next step for this workspace. The project goal is not yet a roadmap. Existing direction: {direction}\nInspect repo evidence read-only. Ask 1–2 concise Decision blocks for consequential one-way-door forks (product scope, stack or architecture). Each uses Decision:, Evidence:, two short options with tradeoffs, and Rule:. Do not call propose_task or write files until choices are answered.")
}

/// The model drafts a complete document; the human approves the exact bytes.
pub fn bootstrap_followup(answers: &[(String, String)]) -> String {
    let choices = crate::decision::format_decision_reply(answers);
    format!("{choices}\nThe operator answered the project forks. Do not write files. Call propose_task exactly once, title exactly {BOOTSTRAP_TITLE:?}, description exactly the full proposed PROJECT_DIRECTION.md markdown (no code fences): ## Goal, ## Verify Command grounded in repository evidence (one executable command on its own line, explanatory prose outside the command), ## Milestones; ordered ### Milestone N (STATUS): Title, first CURRENT, later UPCOMING, each with Exit criteria:. On explicit approval Rust writes this document. Do not propose other tasks.")
}

/// The prompt the Build button sends as one turn.
///
/// It names the direction file the plan must be built against, the tool the step
/// must come through, and the hold on changing files until the operator accepts a
/// task — the whole flow is one turn's prompt, so nothing outside `protocol` needs
/// to know the flow exists. `active_milestone` is the summary of the workspace's
/// CURRENT milestone (title and exit criteria) when `PROJECT_DIRECTION.md`
/// declares one; `None` bootstraps a roadmap instead — the agent proposes exactly
/// ONE `propose_task` whose title and description carry the ordered 3–5 stage plan
/// in the `### Milestone N (STATUS): Title` shape `protocol::milestones` parses, and
/// the description states that accepting the step creates `PROJECT_DIRECTION.md` at
/// the workspace root with that roadmap, so later Build turns lock onto the CURRENT
/// milestone.
pub fn prompt(active_milestone: Option<&str>) -> String {
    let base = "Build the next step for this workspace. Read PROJECT_DIRECTION.md; if it is absent, read .pi/direction.md only as a read-only fallback. Inspect the files you need \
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
        None => format!(
            "{base}\n\n\
             Inspect the repo and the goal in PROJECT_DIRECTION.md to see what this workspace is building. \
             The workspace has no \"## Milestones\" roadmap yet, so your single job is to propose the \
             roadmap itself: call propose_task exactly ONCE with a short title naming the workspace and \
             \"milestone roadmap\", and a description containing one concrete, ordered 3–5 stage milestone \
             roadmap — each stage written in document order as \"### Milestone N (STATUS): Title\" with \
             milestone 1 marked CURRENT, every later milestone marked UPCOMING, and each stage carrying \
             an \"Exit criteria:\" line of concrete, observable conditions. In the description, state \
             that accepting this step creates PROJECT_DIRECTION.md at the workspace root with that \
             roadmap under a \"## Milestones\" section, preserving any existing Goal and Verify Command \
             sections, so later Build turns lock onto the CURRENT milestone. Propose nothing else — one \
             proposal, no other steps. Finish with one short summary sentence."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::milestones::MilestoneStatus;

    const MILESTONE: &str = "\"Structured Milestones & Scope Enforcement\" (Milestone 1, CURRENT). \
     Its exit criteria: Opening any repo with Milestones keeps Build laser-focused on the active milestone.";

    #[test]
    fn the_build_prompt_plans_against_the_saved_direction_and_surfaces_steps_as_proposals() {
        let prompt = prompt(None);

        assert!(prompt.contains("PROJECT_DIRECTION.md"), "the plan must be framed by the direction file: {prompt}");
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
    fn without_a_milestone_the_prompt_bootstraps_a_roadmap_instead_of_scoping_work() {
        let prompt = prompt(None);

        // The roadmap shape the prompt asks for must match the one
        // `protocol::milestones::parse` accepts, without re-declaring the parser.
        assert!(prompt.contains("### Milestone N (STATUS): Title"), "the bootstrap must ask for the parsed heading shape: {prompt}");
        assert!(
            prompt.contains(MilestoneStatus::Current.as_str()),
            "the roadmap's first milestone must be CURRENT: {prompt}"
        );
        assert!(
            prompt.contains(MilestoneStatus::Upcoming.as_str()),
            "every later milestone must be UPCOMING: {prompt}"
        );
        assert!(prompt.contains("Exit criteria:"), "every milestone must carry exit criteria: {prompt}");
        assert!(prompt.contains("3–5"), "the roadmap is an ordered 3–5 stage plan: {prompt}");
        assert!(prompt.contains("roadmap"), "the no-milestone prompt must be about the roadmap: {prompt}");
    }

    #[test]
    fn the_bootstrap_roadmap_arrives_as_one_propose_task_that_writes_project_direction() {
        let prompt = prompt(None);

        // Bootstrap is one task proposal — not a Decision Card — and the task it
        // proposes must persist the roadmap into PROJECT_DIRECTION.md so later
        // turns lock onto CURRENT.
        assert!(
            prompt.contains("call propose_task exactly ONCE"),
            "the bootstrap must come through exactly one proposal: {prompt}"
        );
        assert!(
            prompt.contains("accepting this step creates PROJECT_DIRECTION.md at the workspace root"),
            "the proposal must say accepting it writes the roadmap file: {prompt}"
        );
        assert!(
            prompt.contains("preserving any existing Goal and Verify Command sections"),
            "the roadmap write must preserve the existing direction sections: {prompt}"
        );
        assert!(
            prompt.contains("later Build turns lock onto the CURRENT milestone"),
            "the persisted roadmap must scope future Build turns: {prompt}"
        );
    }

    #[test]
    fn without_a_milestone_the_prompt_keeps_its_current_behavior() {
        let prompt = prompt(None);

        // The no-roadmap branch still plans against the direction and must not
        // carry the scope-enforcement or advance framing reserved for an active
        // milestone, nor any roadmap-planning-as-decision language.
        assert!(prompt.contains("PROJECT_DIRECTION.md"), "the bootstrap still plans against the direction: {prompt}");
        assert!(
            !prompt.contains("ONLY task you propose must directly advance this CURRENT milestone"),
            "scope enforcement only applies with an active milestone: {prompt}"
        );
        assert!(!prompt.contains("Advance to the next milestone?"), "no advance decision without an active milestone: {prompt}");
        assert!(
            !prompt.contains("Approve a milestone roadmap for this workspace?"),
            "roadmap planning is no longer a Decision Card: {prompt}"
        );
    }
}