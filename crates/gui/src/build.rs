//! One read-only planning protocol. Build, Maintain and Auto differ in policy,
//! not in task/result representation or acceptance mechanics.
use protocol::desk::DispatchAction;

pub fn roadmap_prompt(direction:&str)->String{
    format!("The existing PROJECT_DIRECTION.md has no canonical roadmap. Preserve all prose and Verify. Inspect workspace evidence read-only. If an actually unresolved consequential product decision blocks a plan, use ask_choices; otherwise use propose_roadmap with the agreed context and ordered meaningful product outcomes. Group the implementation steps and tests needed for one usable outcome into one milestone; scaffolding, running checks, committing, and updating Direction are lifecycle operations, not separate product milestones. A small project may need only one milestone. Rust assigns status and number; only the validated section is saved after acceptance. Never write files or claim a verification command is already saved when it is not. Verification is planned separately. Existing Direction:\n{direction}")
}
pub fn roadmap_followup(answers:&[(String,String)])->String{
    let choices=crate::decision::format_decision_reply(answers);
    format!("{choices}\nContinue read-only. Use propose_roadmap with selected choices in context and meaningful product outcomes/exit criteria, grouping supporting implementation and check steps. If another genuine consequential choice is unresolved, use ask_choices. Do not write files or propose a Verify command.")
}
pub fn work_prompt(action:DispatchAction,active:Option<&str>)->String{
    let policy=match action{
        DispatchAction::Build=>"Build the next step for this workspace. Seek the highest-value concrete implementation toward the agreed goal.",
        DispatchAction::Maintain=>"Maintain this workspace. Inspect existing code for one concrete defect, broken check, dead code, bottleneck or structural friction; missing features belong to Build.",
        DispatchAction::Auto|DispatchAction::Complete=>"Run the auto direction loop for this workspace. Each accepted step runs in a fresh context, scoped to the agreed milestone; the loop pauses for a decision, failed verification or lack of verified committed progress.",
        DispatchAction::Task=>"Plan the requested work for this workspace.",
        DispatchAction::Verify=>"Verification is host-owned, never planned by a model.",
    };
    let scope=active.map_or("No CURRENT milestone is active. Explain what is needed with ask_choices or finish_discovery; Maintain may report a concrete existing defect.".into(),|m|format!("CURRENT milestone: {m}. Work must serve this milestone. If actual evidence shows its exit criteria are satisfied, use propose_advance, not a work proposal."));
    format!("{policy}\nRead PROJECT_DIRECTION.md and inspect actual source. Do not write to the workspace and do not run commands during this planning turn. Return one typed result: propose_task for a concrete self-contained step, ask_choices only for consequential unresolved choices, propose_advance only for a satisfied CURRENT milestone, or finish_discovery if no work is justified. {scope} The native runtime records and routes the result; ordinary prose is not a decision.")
}
pub fn prompt(active:Option<&str>)->String{work_prompt(DispatchAction::Build,active)}

#[test]
fn shared_policy_keeps_discovery_read_only_and_typed(){
    for action in [DispatchAction::Build,DispatchAction::Maintain,DispatchAction::Auto]{
        let p=work_prompt(action,Some("M1"));
        assert!(p.contains("PROJECT_DIRECTION.md")&&p.contains("Do not write")&&p.contains("do not run commands"));
        assert!(p.contains("propose_task")&&p.contains("ask_choices")&&p.contains("propose_advance")&&p.contains("finish_discovery"));
        assert!(p.contains("CURRENT milestone: M1"));
    }
    let p=roadmap_prompt("Detailed\nlegacy\nprose");
    assert!(p.contains("propose_roadmap")&&p.contains("Preserve all prose and Verify"));
}
