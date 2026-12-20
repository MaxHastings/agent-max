use super::*;
use protocol::{
    desk::{DispatchAction, Proposal, ForegroundEffect},
    desk_policy::{self, DispatchReceipt, Policy, ReviewState},
    evidence::Observation,
};

#[derive(Debug)]
pub(super) struct ForegroundRequest{
    pub turn_id:u64,
    pub id:String,
    pub invocation_id:String,
    pub deadline_ms:u64,
    pub effect:ForegroundEffect,
}

#[derive(Debug)]
pub(super) struct ProactiveRun {
    pub rows: usize,
    pub session: String,
    pub evidence: Vec<Observation>,
    pub failed: bool,
}
#[derive(Default)]
pub(super) struct Control {
    loaded: bool,
    pub policy: Policy,
    pub review: ReviewState,
    last_queue_check: Option<std::time::Instant>,
    queue_unreadable:bool,
    outcomes_initialized:bool,
    delivered_outcomes:std::collections::HashSet<String>,
    outcome_retry:Option<std::time::Instant>,
    objectives_initialized:bool,
    objective_retry:Option<std::time::Instant>,
    objective_read_failures:usize,
}
impl Control {
    pub fn load(&mut self, root: &Path) {
        if !self.loaded {
            self.policy = desk_policy::load(root, "policy.json");
            self.review = desk_policy::load(root, "review.json");
            self.loaded = true;
        }
    }
}
pub(super) fn save_policy(delegate: &AppDelegate, value: &Value) {
    let ivars = delegate.ivars();
    let mut active = ivars.state.borrow_mut();
    let Some(root) = active
        .workspace
        .clone()
        .filter(|p| protocol::desk::is_desk(p))
    else {
        return;
    };
    let old: Policy = desk_policy::load(&root, "policy.json");
    let result =
        desk_policy::from_ui(value, &protocol::desk::known_workspaces()).and_then(|mut policy| {
            for grant in &mut policy.grants {
                if let Some(previous) = old.grants.iter().find(|g| {
                    g.workspace == grant.workspace
                        && g.action == grant.action
                        && g.expected_direction == grant.expected_direction
                        && g.prompt == grant.prompt
                        && g.editable_paths == grant.editable_paths
                }) {
                    grant.id = previous.id.clone();
                }
            }
            desk_policy::save(&root, "policy.json", &policy)
                .map(|_| policy)
                .map_err(|e| e.to_string())
        });
    match result {
        Ok(policy) => {
            let mut control = ivars.desk_control.borrow_mut();
            control.load(&root);
            control.policy = policy;
            let mut poll = ivars.evidence.borrow_mut();
            poll.last = None;
            poll.latest.clear();
            poll.discard_pending = poll.rx.is_some();
            active.status = Some("Desk review preferences saved.".into());
        }
        Err(e) => active.status = Some(format!("Desk preferences not saved: {e}")),
    }
}
fn desk_runtime<T>(
    delegate: &AppDelegate,
    root: &Path,
    func: impl FnOnce(&mut WorkspaceRuntime) -> T,
) -> Option<T> {
    let ivars = delegate.ivars();
    let mut active = ivars.state.borrow_mut();
    if active.workspace.as_deref() == Some(root) {
        return Some(func(&mut active));
    }
    drop(active);
    ivars.background.borrow_mut().get_mut(root).map(func)
}
fn ensure_desk(delegate: &AppDelegate, root: &Path) {
    if desk_runtime(delegate, root, |r| {
        if r.agent.is_none() {
            start_runtime(r);
        }
    })
    .is_some()
    {
        return;
    }
    let mut transcript = transcript::Transcript::default();
    session::replay_latest(root, &mut transcript);
    let mut runtime = WorkspaceRuntime {
        workspace: Some(root.to_owned()),
        active_session: session::latest_session(root),
        transcript,
        ..Default::default()
    };
    start_runtime(&mut runtime);
    delegate
        .ivars()
        .background
        .borrow_mut()
        .insert(root.to_owned(), runtime);
}
fn busy(r: &WorkspaceRuntime) -> bool {
    r.streaming_turn.is_some() || r.dispatch_pending || r.new_thread_pending || r.auto.active
}
/// Request a stop against the current runtime. No speculative rollback or claim
/// of completion: the worker's terminal event is authoritative. A queued dispatch
/// that hasn't emitted its ID receives Stop as soon as TurnStarted arrives.
pub(super) fn request_stop(runtime: &mut WorkspaceRuntime) -> String {
    let was_auto = runtime.auto.active;
    if let (Some(workspace),Some(root))=(runtime.workspace.as_ref(),protocol::desk::root()){
        for mut item in protocol::action_history::objectives(&root).into_iter().filter(|o|o.stage==protocol::action_history::ObjectiveStage::Queued&&Path::new(&o.workspace)==workspace){
            item.stage=protocol::action_history::ObjectiveStage::Cancelled;item.detail="Queued work cancelled at your request.".into();
            if protocol::action_history::record_objective(&root,&item).is_ok(){runtime.outcome_ready=true;}
        }
    }
    let stop_saved=workflow::mark_objective_stop_requested(runtime);
    let warning=if stop_saved{""}else{" Durable Stop could not be recorded; do not restart until the journal is repaired."};
    if !stop_saved{runtime.status=Some(format!("Stop requested.{warning}"));}
    runtime.auto.active = false;
    if runtime.stop_requested { return "Stop already requested; waiting for the worker.".into(); }
    if let (Some(handle), Some(turn_id)) = (runtime.agent.as_ref(), runtime.streaming_turn) {
        if handle.cancel(turn_id) {
            runtime.stop_requested=true;
            return format!("Stop requested; waiting for the worker. Any existing edits are preserved for review.{warning}");
        }
        return "Could not send Stop; the worker is unavailable.".into();
    }
    if runtime.dispatch_pending && runtime.agent.is_some() {
        runtime.stop_requested=true;
        return format!("Stop requested for the queued dispatch; waiting for the worker to start.{warning}");
    }
    if was_auto {workflow::finish_requested_stop(runtime);runtime.status.get_or_insert_with(||"Auto paused at your request.".into());runtime.outcome_ready=true;finish_auto_outcome(runtime,None); "Auto paused.".into() } else { "No active work to stop.".into() }
}

fn stoppable_linked_run(runs: Vec<protocol::action_history::Run>, target: &Path, worker_session: &str, turn: u64) -> Option<protocol::action_history::Run> {
    // Do not skip a newer terminal receipt and accidentally revive an older
    // requested/started row whose event is still waiting in the GUI channel.
    runs.into_iter().rev().find(|r|Path::new(&r.workspace)==target&&r.session==worker_session&&r.turn==turn)
        .filter(|r|!r.phase.terminal())
}

/// Typed results are authoritative. A historical, uniquely linked proposal
/// can be imported only by validating its canonical plan section against a
/// pinned unstructured Direction; its display title has no meaning.
#[derive(Clone,Debug)]
enum LinkedPlan{Typed(protocol::planning::Result),LegacyRoadmap(String),LegacyWork{title:String,description:String}}
impl LinkedPlan{
    fn section(&self)->Option<String>{match self{Self::Typed(protocol::planning::Result::Roadmap{draft})=>draft.render(),Self::LegacyRoadmap(section)=>Some(section.clone()),_=>None}}
    fn work(&self)->Option<(String,String)>{match self{Self::Typed(protocol::planning::Result::Work{title,description})|Self::LegacyWork{title,description}=>Some((title.clone(),description.clone())),_=>None}}
    fn choices(&self)->Option<&[protocol::planning::Choice]>{if let Self::Typed(protocol::planning::Result::Choice{questions})=self{Some(questions)}else{None}}
}
fn linked_plan(run:&protocol::action_history::Run,events:&[Event])->Option<LinkedPlan>{
    let mut results=events.iter().filter_map(|e|if let Event::PlanningResult{turn_id,result}=e{(*turn_id==run.turn).then_some(result)}else{None});
    let mut legacy=events.iter().filter_map(|e|if let Event::Proposal{turn_id,title,description}=e{(*turn_id==run.turn).then_some((title,description))}else{None});
    if let Some(result)=results.next(){
        if results.next().is_some()||legacy.next().is_some()||!result.allowed(run.discovery_mode?){return None;}
        return Some(LinkedPlan::Typed(result.clone()));
    }
    let (title,description)=legacy.next()?;
    if legacy.next().is_some()||run.discovery_mode.is_some(){return None;}
    let old=run.discovery_basis.as_ref().map(|b|b.direction.authoritative.as_deref().or(b.direction.legacy.as_deref()).unwrap_or(""));
    if old.is_some_and(protocol::direction::needs_bootstrap){
        return protocol::milestones::legacy_section(description).map(LinkedPlan::LegacyRoadmap);
    }
    // Historical ordinary work can be displayed; acceptance additionally
    // requires its exact old basis and canonical state.
    Some(LinkedPlan::LegacyWork{title:title.clone(),description:description.clone()})
}
fn resolve_choices(forks:&[decision::DecisionFork],choices:&[protocol::desk::ChoiceAnswer])->Option<Vec<(String,String)>>{
    if forks.is_empty() || forks.len()!=choices.len(){return None;}
    forks.iter().enumerate().map(|(i,fork)|{
        let selected=choices.iter().filter(|c|c.question==i+1).collect::<Vec<_>>();
        if selected.len()!=1{return None;}
        let option=fork.options.get(selected[0].option.checked_sub(1)?)?;
        Some((fork.question.clone(),decision::selected_text(option)))
    }).collect()
}
/// Exact current linked outcome, single-use and bound to its originating Desk
/// thread and immutable discovery basis, not the visible title or latest prose.
fn owned_discovery(root:&Path,desk_session:&str,job_id:&str)->Option<(protocol::action_history::Run,LinkedPlan)>{
    let decisions=protocol::action_history::read_decisions(root).ok()?;
    let owned=decisions.iter().any(|d|d.proposal_id==job_id&&d.session==desk_session&&d.notify);
    if !owned||protocol::action_history::continuation_consumed(&decisions,job_id){return None;}
    let run=protocol::action_history::read_runs(root).ok()?.into_iter().rev().find(|r|r.proposal_id==job_id)
        .filter(|r|matches!(r.action,DispatchAction::Build|DispatchAction::Maintain|DispatchAction::Auto|DispatchAction::Complete)&&r.phase==protocol::action_history::RunPhase::Finished)?;
    let target=Path::new(&run.workspace);
    if !protocol::desk::known_workspaces().contains(&target.to_path_buf())||protocol::recovery::has_unresolved(target)||session::latest_session(target).as_deref()!=Some(run.session.as_str()){return None;}
    if !run.discovery_basis.as_ref().is_some_and(|b|b.current(target)){return None;}
    let events=session::strict_session_events(target,&run.session)?;
    if events.iter().rev().find_map(|e|if let Event::TurnStarted{turn_id,..}=e{Some(*turn_id)}else{None})!=Some(run.turn){return None;}
    let plan=linked_plan(&run,&events)?;
    Some((run,plan))
}
/// The initiating Desk conversation owns pending results and follow-up
/// choices. Deleting it during linked work would orphan that authority.
pub(super) fn desk_session_deletion_blocked(root:&Path,session_id:&str)->bool{
    let (Ok(decisions),Ok(runs))=(protocol::action_history::read_decisions(root),protocol::action_history::read_runs(root))else{return true;};
    let ids:std::collections::HashSet<_>=decisions.into_iter()
        .filter(|d|d.session==session_id&&d.notify).map(|d|d.proposal_id).collect();
    let Ok(objectives)=protocol::action_history::read_objectives(root)else{return true;};
    if objectives.iter().any(|o|ids.contains(&o.id)&&(o.stage.active()||o.stage==protocol::action_history::ObjectiveStage::Queued)){return true;}
    let mut latest=std::collections::HashMap::new();
    for run in runs{if ids.contains(&run.proposal_id){latest.insert(run.proposal_id.clone(),run);}}
    if latest.values().any(|run|!run.phase.terminal()){return true;}
    ids.iter().any(|id|owned_discovery(root,session_id,id).is_some())
}
fn restore_discovery_runtime(delegate:&AppDelegate,run:&protocol::action_history::Run)->bool{
    let target=PathBuf::from(&run.workspace);
    if desk_runtime(delegate,&target,|_|()).is_none(){
        let mut transcript=transcript::Transcript::default();session::replay_session(&target,&run.session,&mut transcript);
        delegate.ivars().background.borrow_mut().insert(target.clone(),WorkspaceRuntime{workspace:Some(target.clone()),active_session:Some(run.session.clone()),transcript,..Default::default()});
    }
    desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||runtime.active_session.as_deref()!=Some(run.session.as_str()){return false;}
        if runtime.agent.is_none(){start_runtime(runtime);}
        runtime.agent.is_some()
    }).unwrap_or(false)
}
fn route_build_choice(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str,choices:&[protocol::desk::ChoiceAnswer])->String{
    let Some((run,plan))=owned_discovery(root,desk_session,job_id)else{return "No choice applied: original discovery is stale or unavailable.".into();};
    let Some(answers)=plan.choices().and_then(|forks|resolve_choices(forks,choices))else{return "No choice applied: exact question and option IDs required.".into();};
    let Some(mode)=run.discovery_mode else{return "No typed choice available; run Build again.".into();};
    if !restore_discovery_runtime(delegate,&run){return "No choice applied: workspace is busy or worker unavailable.".into();}
    let target=PathBuf::from(&run.workspace);
    let choice=if mode==protocol::planning::Mode::Roadmap{build::roadmap_followup(&answers)}else{format!("{}\nContinue this decision read-only; use typed planning results.",decision::format_decision_reply(&answers))};
    let proposal=Proposal::Dispatch{workspace:run.workspace.clone(),action:run.action,prompt:Some(choice.clone()),expected_direction:None,expected_revision:None};
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:Some(job_id.into()),editable_paths:vec![],known_no_effect:false};
    let queued=desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||!run.discovery_basis.as_ref().is_some_and(|b|b.current(&target)){return false;}
        if protocol::action_history::record_decision(root,&record("Linked planning continuation requested; dispatch not yet confirmed.".into())).is_err(){return false;}
        let objective=protocol::action_history::objectives(root).into_iter().find(|o|o.id==job_id && o.stage==protocol::action_history::ObjectiveStage::Paused);
        let sent=if let Some(objective)=objective {workflow::continue_objective(runtime,objective,id,&run,&choice,mode)}else{runtime.agent.as_ref().is_some_and(|h|h.start_linked_planning(id,run.action,&choice,mode))};
        if sent{runtime.dismissed_decision_row=Some(runtime.transcript.rows().len());runtime.dispatch_pending=true;}
        sent
    }).unwrap_or(false);
    if !queued{
        let outcome="No choice applied: no planning continuation was dispatched.".to_string();
        let mut receipt=record(outcome.clone());receipt.known_no_effect=true;
        let _=protocol::action_history::record_decision(root,&receipt);
        return outcome;
    }
    let outcome=format!("Dispatched {} to {}: continuing the selected choices.",run.action.label(),target.file_name().unwrap_or_default().to_string_lossy());
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));
    outcome
}
/// One save transition used by workspace and Desk; no whole document rewrite.
pub(super) fn save_roadmap(target:&Path,basis:&protocol::action_history::DiscoveryBasis,section:&str)->Result<String,String>{
    if !basis.current(target){return Err("Direction or workspace changed since discovery; run Build again.".into());}
    let old=basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("");
    let content=protocol::milestones::initialize(old,section).ok_or("Invalid or existing canonical roadmap; no change saved.")?;
    protocol::direction::write_snapshot(target,&basis.direction,&content).map_err(|e|e.to_string())?;
    Ok(content)
}
fn accept_roadmap(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str,admitted:&mut Option<String>)->String{
    let Some((run,plan))=owned_discovery(root,desk_session,job_id)else{return "No roadmap saved: original discovery is stale, resolved or unavailable.".into();};
    let Some(section)=plan.section()else{return "No roadmap saved: linked outcome is not a validated roadmap.".into();};
    let target=PathBuf::from(&run.workspace);
    let Some(basis)=run.discovery_basis.as_ref()else{return "No roadmap saved: discovery basis unavailable.".into();};
    if target_busy(delegate,&target){return "No roadmap saved: workspace is busy.".into();}
    let _lease=if !desk_runtime(delegate,&target,|r|r.agent.is_some()).unwrap_or(false){match protocol::lease::acquire(&target){Ok(v)=>Some(v),Err(_)=>return "No roadmap saved: workspace is owned by another app.".into()}}else{None};
    let old=basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("");
    let Some(content)=protocol::milestones::initialize(old,&section)else{return "No roadmap saved: invalid or existing canonical roadmap.".into();};
    let proposal=Proposal::Direction{workspace:run.workspace.clone(),content:content.clone(),summary:"Save exact linked roadmap, preserving existing Direction".into(),expected:basis.direction.authoritative.clone(),expected_legacy:basis.direction.legacy.clone()};
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:false,continuation_of:Some(job_id.into()),editable_paths:vec![],known_no_effect:false};
    if protocol::action_history::record_decision(root,&record("Linked roadmap requested; save not yet confirmed.".into())).is_err(){return "No roadmap saved: journal unavailable.".into();}
    let outcome=match save_roadmap(&target,basis,&section){
        Ok(content)=>{*admitted=Some(run.workspace.clone());desk_runtime(delegate,&target,|r|{
            r.direction=content;
            if let LinkedPlan::Typed(result)=&plan{if let Some((title,description))=result.proposal_text(){r.transcript.decide_proposal(run.turn,&title,&description,true);}}
            if let Some(handle)=&r.agent{handle.list_changes();}
        });if protocol::task_scope::verify_command(old).is_some(){"Roadmap saved with the existing trusted Verify command. Auto is available.".into()}else{"Roadmap saved. Choose a trusted Verify Command before scoped implementation.".into()}},
        Err(error)=>format!("No roadmap saved: {error}")
    };
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));outcome
}
pub(super) fn verified_transition(target:&Path,basis:&protocol::action_history::DiscoveryBasis)->bool{
    if protocol::recovery::has_unresolved(target){return false;}
    let command=basis.direction.authoritative.as_deref().and_then(protocol::task_scope::verify_command);
    let evidence=protocol::evidence::snapshot(target);
    evidence.coherent&&command.is_some()&&evidence.verification_current==Some(true)&&evidence.verification.as_ref().filter(|v|!v.temporary).and_then(|v|v.command.as_ref())==command.as_ref()
}
pub(super) fn save_advance(target:&Path,basis:&protocol::action_history::DiscoveryBasis)->Result<String,String>{
    if protocol::recovery::has_unresolved(target){return Err("Retained work must settle before advancing a milestone.".into());}
    if !basis.current(target){return Err("Direction or workspace changed since discovery.".into());}
    if !verified_transition(target,basis){return Err("No passing saved verification for this exact workspace revision. Run the check before advancing.".into());}
    let old=basis.direction.authoritative.as_deref().ok_or("No canonical Direction")?;
    let content=protocol::milestones::advance(old).ok_or("No valid CURRENT transition")?;
    protocol::direction::write_snapshot(target,&basis.direction,&content).map_err(|e|e.to_string())?;Ok(content)
}
fn accept_advance(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str,admitted:&mut Option<String>)->String{
    let Some((run,plan))=owned_discovery(root,desk_session,job_id)else{return "No milestone advanced: discovery is stale, resolved or unavailable.".into();};
    if !matches!(plan,LinkedPlan::Typed(protocol::planning::Result::Advance{..})){return "No milestone advanced: linked result is not a transition.".into();}
    let target=PathBuf::from(&run.workspace);
    let Some(basis)=run.discovery_basis.as_ref()else{return "No milestone advanced: basis unavailable.".into();};
    if target_busy(delegate,&target){return "No milestone advanced: workspace is busy.".into();}
    let Some(content)=basis.direction.authoritative.as_deref().and_then(protocol::milestones::advance)else{return "No milestone advanced: no valid transition.".into();};
    let objective=protocol::action_history::objectives(root).into_iter().find(|o|o.id==job_id&&o.stage==protocol::action_history::ObjectiveStage::Paused);
    let needs_check=objective.is_some()||!verified_transition(&target,basis);
    // Reuse the exact linked worker for a host-only check; the new run owns its
    // verification and accepted transition as one queue operation.
    if needs_check && !restore_discovery_runtime(delegate,&run){return "No milestone advanced: worker unavailable.".into();}
    let _lease=if !desk_runtime(delegate,&target,|r|r.agent.is_some()).unwrap_or(false){match protocol::lease::acquire(&target){Ok(v)=>Some(v),Err(_)=>return "No milestone advanced: workspace is owned by another app.".into()}}else{None};
    let proposal=Proposal::Direction{workspace:run.workspace.clone(),content,summary:"Accept exact linked milestone transition".into(),expected:basis.direction.authoritative.clone(),expected_legacy:basis.direction.legacy.clone()};
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:needs_check,continuation_of:Some(job_id.into()),editable_paths:vec![],known_no_effect:false};
    if protocol::action_history::record_decision(root,&record("Linked milestone transition requested; save not confirmed.".into())).is_err(){return "No milestone advanced: journal unavailable.".into();}
    if needs_check{
        let queued=desk_runtime(delegate,&target,|r|{let queued=if let Some(objective)=objective {workflow::continue_advance_objective(r,objective,id,basis.clone())}else{r.agent.as_ref().is_some_and(|h|h.run_verification(id,basis.clone(),true))};if queued{r.dispatch_pending=true;}queued}).unwrap_or(false);
        let outcome=if queued{*admitted=Some(run.workspace.clone());format!("Dispatched Verify to {}. The accepted milestone advances only if the saved check passes at the exact revision.",target.file_name().unwrap_or_default().to_string_lossy())}else{"No milestone advanced: worker unavailable.".into()};
        let mut receipt=record(outcome.clone());receipt.known_no_effect= !queued;
        let _=protocol::action_history::record_decision(root,&receipt);return outcome;
    }
    let outcome=match save_advance(&target,basis){Ok(content)=>{*admitted=Some(run.workspace.clone());desk_runtime(delegate,&target,|r|{r.direction=content;if let Some(handle)=&r.agent{handle.list_changes();}});"Milestone advanced; previous Direction and Verify preserved.".into()},Err(error)=>format!("No milestone advanced: {error}")};
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));outcome
}
/// Display eligibility is derived from typed durable records, never model text.
/// The click still revalidates exact source/session/basis before granting.
pub(super) fn pending_trusted_checks(root:&Path,desk_session:&str)->std::collections::HashSet<String>{
    let objectives=protocol::action_history::objectives(root);
    if !objectives.iter().any(|o|o.stage==protocol::action_history::ObjectiveStage::Paused){return Default::default();}
    let (Ok(decisions),Ok(runs))=(protocol::action_history::read_decisions(root),protocol::action_history::read_runs(root))else{return Default::default();};
    objectives.into_iter().filter(|o|o.stage==protocol::action_history::ObjectiveStage::Paused
        &&decisions.iter().any(|d|d.proposal_id==o.id&&d.session==desk_session&&d.notify)
        &&!protocol::action_history::continuation_consumed(&decisions,&o.id))
        .filter(|o|{
            let Some(run)=runs.iter().rev().find(|r|r.proposal_id==o.id&&r.workspace==o.workspace&&r.phase==protocol::action_history::RunPhase::Finished&&r.discovery_mode==Some(protocol::planning::Mode::Verification))else{return false;};
            let target=Path::new(&o.workspace);
            if session::latest_session(target).as_deref()!=Some(run.session.as_str()){return false;}
            session::session_events(target,&run.session).filter(|events|events.iter().rev().find_map(|e|if let Event::TurnStarted{turn_id,..}=e{Some(*turn_id)}else{None})==Some(run.turn)).and_then(|events|linked_plan(run,&events)).is_some_and(|plan|matches!(plan,LinkedPlan::Typed(protocol::planning::Result::Verification{requires_trusted:true,..})))
        }).map(|o|o.id).collect()
}
pub(super) fn decide_trusted_check(delegate:&AppDelegate,job_id:&str,approved:bool)->String{
    let Some((root,desk_session))=({
        let state=delegate.ivars().state.borrow();
        if state.streaming_turn.is_some()||state.dispatch_pending||state.new_thread_pending||self_update::blocked(delegate){None}
        else{state.workspace.as_ref().filter(|p|protocol::desk::is_desk(p)).zip(state.active_session.as_ref()).map(|(p,s)|(p.clone(),s.clone()))}
    })else{return "No access granted: the originating Desk conversation is not ready.".into();};
    if !pending_trusted_checks(&root,&desk_session).contains(job_id){return "This verification request is no longer pending; no access granted.".into();}
    let id=format!("trusted-check-{}-{}",std::process::id(),protocol::evidence::timestamp());
    let outcome=if approved{accept_linked_verification(delegate,&root,&desk_session,&id,job_id)}else{
        let Some(original)=protocol::action_history::decisions(&root).into_iter().rev().find(|d|d.proposal_id==job_id&&d.session==desk_session&&d.notify)else{return "No access granted.".into();};
        let outcome="No broader access granted. The project remains paused.".to_string();
        let declined=protocol::action_history::Decision{proposal_id:id,workspace:original.workspace,session:desk_session.clone(),proposal:original.proposal,outcome:outcome.clone(),at:protocol::evidence::now(),notify:false,continuation_of:Some(job_id.into()),editable_paths:original.editable_paths,known_no_effect:false};
        if protocol::action_history::record_decision(&root,&declined).is_ok(){outcome}else{"No access granted; could not record the decline.".into()}
    };
    let event=Event::DeskTrustedCheckDecision{job_id:job_id.into(),approved,outcome:outcome.clone()};
    if session::append_desk_event(&root,&desk_session,&event).is_ok(){delegate.ivars().state.borrow_mut().transcript.apply(&event);}
    outcome
}
fn accept_linked_verification(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str)->String{
    let Some((run,plan))=owned_discovery(root,desk_session,job_id)else{return "No check saved: the exact proposed check is stale, resolved or unavailable.".into();};
    let LinkedPlan::Typed(protocol::planning::Result::Verification{command,requires_trusted:true,..})=plan else{return "No broader check granted: this is not an exact pending trusted-check decision.".into();};
    let Some(objective)=protocol::action_history::objectives(root).into_iter().find(|o|o.id==job_id&&o.stage==protocol::action_history::ObjectiveStage::Paused)else{return "No check saved: its originating project objective is unavailable.".into();};
    let target=PathBuf::from(&run.workspace);
    let Some(basis)=run.discovery_basis.as_ref()else{return "No check saved: its exact basis is unavailable.".into();};
    let old=basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("");
    let Some(content)=protocol::task_scope::append_planned_verify(old,&command,protocol::task_scope::VerifyMode::Trusted,&[])else{return "No check saved: the existing check or proposed command is no longer valid.".into();};
    if !restore_discovery_runtime(delegate,&run)||!basis.current(&target){return "No check saved: workspace changed or worker unavailable.".into();}
    let proposal=Proposal::Direction{workspace:run.workspace.clone(),content:content.clone(),summary:"Human accepted exact proposed trusted check".into(),expected:basis.direction.authoritative.clone(),expected_legacy:basis.direction.legacy.clone()};
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:Some(job_id.into()),editable_paths:objective.editable_paths.clone(),known_no_effect:false};
    if protocol::action_history::record_decision(root,&record("Exact trusted check requested; save not yet confirmed.".into())).is_err(){return "No check saved: action journal unavailable.".into();}
    let unchanged_source=protocol::revision::capture_except_direction(&target);
    let outcome=if unchanged_source.is_some()&&basis.current(&target)&&protocol::direction::write_snapshot(&target,&basis.direction,&content).is_ok(){
        let next=protocol::action_history::DiscoveryBasis::capture(&target).filter(|b|b.direction.authoritative.as_deref()==Some(content.as_str())&&protocol::revision::capture_except_direction(&target)==unchanged_source);
        if next.is_some_and(|next|desk_runtime(delegate,&target,|runtime|{runtime.direction=content;workflow::continue_after_saved_check(runtime,objective.clone(),id,next)}).unwrap_or(false)){
            format!("Saved the exact agreed trusted check. Dispatched Complete project to {}.",target.file_name().unwrap_or_default().to_string_lossy())
        }else{"Saved the exact agreed trusted check; project paused because its worker could not continue.".into()}
    }else{"No check saved: Direction changed.".into()};
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));outcome
}
fn accept_linked_task(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str,admitted:&mut Option<String>)->String{
    let Some((run,plan))=owned_discovery(root,desk_session,job_id)else{return "No task started: linked discovery is stale, resolved or unavailable.".into();};
    let Some((title,description))=plan.work()else{return "No task started: linked outcome is not work.".into();};
    let target=PathBuf::from(&run.workspace);
    if target_busy(delegate,&target){return "No task started: workspace is busy.".into();}
    let Some(basis)=run.discovery_basis.as_ref()else{return "No task started: discovery basis unavailable.".into();};
    let proposal=Proposal::Dispatch{workspace:run.workspace.clone(),action:DispatchAction::Complete,prompt:Some(format!("{title}: {description}")),expected_direction:basis.direction.authoritative.clone(),expected_revision:Some(basis.revision.clone())};
    if !foreground_proposal_allowed(&proposal){return "No task started: linked workspace or exact basis changed.".into();}
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:Some(job_id.into()),editable_paths:vec![],known_no_effect:false};
    if protocol::action_history::record_decision(root,&record("Accepted exact linked task; dispatch not yet confirmed.".into())).is_err(){return "No task started: journal unavailable.".into();}
    let outcome=execute_with_admission(delegate,proposal.clone(),&target,id,Authority::Foreground{paths:vec![],create_objective:None,bounded_outcome:true,resume:None},admitted);
    let mut decision=record(outcome.clone());
    // A bounded worker cannot start before an objective checkpoint exists.
    // If the exact basis still holds and strict journals prove neither an
    // objective nor worker run exists for this ID, retry is safe. Otherwise
    // leave the reservation consumed, including any unknown crash interval.
    decision.known_no_effect=basis.current(&target)&&linked_task_never_started(root,id);
    let _=protocol::action_history::record_decision(root,&decision);outcome
}
fn linked_task_never_started(root:&Path,id:&str)->bool{
    matches!(protocol::action_history::read_objectives(root),Ok(items) if items.iter().all(|o|o.id!=id))
        &&matches!(protocol::action_history::read_runs(root),Ok(items) if items.iter().all(|r|r.proposal_id!=id))
}


fn stop_workspace(delegate:&AppDelegate,root:&Path,target:&Path)->String{
        let (outcome,identity,requested)=desk_runtime(delegate,target,|runtime|{
            let identity=runtime.active_session.clone().zip(runtime.streaming_turn);
            let outcome=request_stop(runtime);
            (outcome,identity,runtime.stop_requested)
        }).unwrap_or_else(||("No active work to stop.".into(),None,false));
        // Update the same durable dispatch receipt if the exact linked run is
        // known. The prior dispatch and Stop remain in the append-only history;
        // the terminal worker event, not this receipt, proves cancellation.
        if let (true,Some((worker_session,turn)))=(requested,identity) {
            if let Some(run)=stoppable_linked_run(protocol::action_history::runs(root),target,&worker_session,turn) {
                if let Some(mut decision)=protocol::action_history::decisions(root).into_iter().rev().find(|d|d.proposal_id==run.proposal_id) {
                    decision.outcome=outcome.clone();decision.at=protocol::evidence::now();
                    if let Err(error)=protocol::action_history::record_decision(root,&decision) {eprintln!("Stop receipt journal unavailable: {error}");}
                }
            }
        }
        let name=target.file_name().unwrap_or_default().to_string_lossy();
        let message=format!("{name}: {outcome}");
    message
}

pub(super) fn target_busy(delegate: &AppDelegate, target: &Path) -> bool {
    desk_runtime(delegate, target, |r| busy(r)).unwrap_or(false)
}
pub(super) fn update_desk_receipt(
    delegate: &AppDelegate,
    root: &Path,
    session_id: &str,
    event: &Event,
    proposal: &Proposal,
) -> Result<(), String> {
    let Event::DeskDecision {
        proposal_id,
        outcome,..
    } = event
    else {
        return Err("Invalid Desk receipt".into());
    };
    protocol::action_history::record_decision(
        root,
        &protocol::action_history::Decision {
            proposal_id: proposal_id.clone(),
            workspace: proposal.workspace().into(),
            session: session_id.into(),
            proposal: proposal.clone(),
            outcome: outcome.clone(),
            at: protocol::evidence::now(),
            continuation_of:None,editable_paths:vec![],known_no_effect:false,
            notify: protocol::action_history::decisions(root).into_iter().rev().find(|d|d.proposal_id==*proposal_id).map_or(outcome=="Approved — result not yet confirmed",|d|d.notify),
        },
    )
    .map_err(|e| e.to_string())?;
    session::append_desk_event(root, session_id, event).map_err(|e| e.to_string())?;
    desk_runtime(delegate, root, |r| {
        if r.active_session.as_deref() == Some(session_id) {
            r.transcript.apply(event);
        }
    });
    Ok(())
}
pub(super) type ResumeCandidate=protocol::recovery::ForegroundContinuation;

pub(super) enum Authority{Foreground{paths:Vec<String>,create_objective:Option<String>,bounded_outcome:bool,resume:Option<ResumeCandidate>},Reviewed,Standing(Box<Option<protocol::task_scope::Scope>>)}
fn ensure_workspace_runtime(delegate:&AppDelegate,target:&Path){
    if desk_runtime(delegate, target, |_| ()).is_none() {
        let mut transcript = transcript::Transcript::default();
        session::replay_latest(target, &mut transcript);
        delegate.ivars().background.borrow_mut().insert(
            target.to_owned(),
            WorkspaceRuntime {
                workspace: Some(target.to_owned()),
                active_session: session::latest_session(target),
                transcript,
                ..Default::default()
            },
        );
    }
}
pub(super) fn execute(
    delegate: &AppDelegate,
    proposal: Proposal,
    target: &Path,
    id: &str,
    authority:Authority,
) -> String {
    execute_with_admission(delegate,proposal,target,id,authority,&mut None)
}
fn execute_with_admission(
    delegate:&AppDelegate,proposal:Proposal,target:&Path,id:&str,authority:Authority,
    admitted:&mut Option<String>,
)->String{
    let foreground=matches!(authority,Authority::Foreground{..});
    let scope=match &authority {Authority::Standing(scope)=>(**scope).clone(),_=>None};
    if let Err(e) = proposal.validate_dispatch(target) {
        return format!("Not dispatched: {e}");
    }
    if matches!(
        &proposal,
        Proposal::Dispatch {
            action: DispatchAction::Task | DispatchAction::Auto | DispatchAction::Verify | DispatchAction::Complete,
            ..
        } | Proposal::SelfUpdate { .. }
    ) && protocol::recovery::has_unresolved(target)
      && !matches!((&proposal,&authority),(Proposal::Dispatch{action:DispatchAction::Complete,..},Authority::Foreground{resume:Some(_),..}))
    {
        return "Not dispatched: existing interrupted edits could not be safely attributed to one exact previous task. They remain preserved; review the conflicting work before changing them.".into();
    }
    if matches!(proposal,Proposal::Dispatch{action:DispatchAction::Verify|DispatchAction::Complete,..})&&!foreground{return "Verify requires a foreground request.".into();}
    let direct_guard=if let Authority::Foreground{paths,..}=&authority{protocol::desk::DirectTaskGuard::from_proposal(&proposal,paths.clone())}else{None};
    if foreground&&matches!(proposal,Proposal::Dispatch{action:DispatchAction::Task,..})&&direct_guard.is_none(){return "Direct task state unavailable; no edit started.".into();}
    let original_request=if foreground&&matches!(proposal,Proposal::VerifyWorkspace{..}){original_verification_request(id,&proposal).unwrap_or_default()}else{String::new()};
    match proposal {
        Proposal::VerifyWorkspace{basis,check_mode,focus,exact_command,..}=>{
            if !foreground||check_mode==protocol::desk::VerificationMode::Legacy{return "Not verified: an explicit foreground verification mode is required.".into();}
            ensure_workspace_runtime(delegate,target);
            desk_runtime(delegate,target,|runtime|{
                if busy(runtime)||!basis.current(target){return "Not dispatched: workspace is busy or the exact check basis changed.".into();}
                if runtime.agent.is_none(){start_runtime(runtime);}
                let temporary=check_mode!=protocol::desk::VerificationMode::Saved;
                let queued=runtime.agent.as_ref().is_some_and(|h|if temporary{
                    h.run_temporary_verification(id,(*basis).clone(),focus.unwrap_or_else(||"Check the project's current agreed behavior with a meaningful local confined verification, without editing anything.".into()),original_request,exact_command)
                }else{h.run_verification(id,*basis,false)});
                if queued{runtime.dispatch_pending=true;runtime.notice=None;format!("Dispatched Verify to {} ({})",target.file_name().unwrap_or_default().to_string_lossy(),if temporary{"temporary confined check"}else{"saved check"})}
                else{"Not dispatched: verification worker unavailable.".into()}
            }).unwrap_or_else(||"Not dispatched: verification worker unavailable.".into())
        },
        Proposal::RegisterWorkspace{identity,..}=>{
            if !foreground{return "Not registered: an explicit foreground project registration is required.".into();}
            if protocol::desk::registered_workspace(target){return format!("{} is already registered; no project files changed.",target.display());}
            let mut state=delegate.ivars().state.borrow_mut();
            match persistence::register_existing_workspace(&mut state.recent_workspaces,&identity){
                Ok(())=>format!("Registered existing project {}. No project files changed and no work started.",target.display()),
                Err(error)=>format!("Not registered: {error}"),
            }
        },
        Proposal::CreateWorkspace {
            ref workspace,
            start_build,
            ..
        } => {
            let target = match protocol::desk::create_workspace(&proposal) {
                Ok(target) => target,
                Err(error) => return format!("Not created: {error}"),
            };
            let ivars = delegate.ivars();
            let mut state = ivars.state.borrow_mut();
            let registration =
                persistence::register_new_workspace(&mut state.recent_workspaces, &target);
            drop(state);
            if let Err(error) = registration {
                return format!(
                    "Created {workspace}, but could not register it: {error}. Open it manually."
                );
            }
            *admitted=Some(workspace.clone());
            if let Authority::Foreground{create_objective:Some(goal),bounded_outcome,..}=&authority {
                let expected_direction=protocol::direction::read_authoritative(&target).ok().flatten();
                let expected_revision=protocol::revision::capture(&target);
                let request=Proposal::Dispatch{workspace:workspace.clone(),action:DispatchAction::Complete,prompt:Some(goal.clone()),expected_direction,expected_revision};
                let outcome=execute_with_admission(delegate,request,&target,id,Authority::Foreground{paths:vec![],create_objective:None,bounded_outcome:*bounded_outcome,resume:None},admitted);
                format!("Created and registered {workspace}. {outcome}")
            }else if start_build {
                let request = Proposal::Dispatch {
                    workspace: workspace.clone(),
                    action: DispatchAction::Build,
                    prompt: None,
                    expected_direction: None,
                    expected_revision: None,
                };
                let outcome = execute_with_admission(delegate, request, &target, id, authority,admitted);
                format!("Created and registered {workspace}. {outcome}")
            } else {
                format!("Created and registered {workspace}; Git initialized and Direction saved.")
            }
        }
        Proposal::SelfUpdate { .. } => self_update::prepare(delegate, target),
        Proposal::Direction {
            content,
            expected,
            expected_legacy,
            ..
        } => {
            // Do not invalidate the basis of an active or retained task.
            // The existing durable queued Direction path handles deferred
            // updates; this direct CAS must never bypass that boundary.
            if target_busy(delegate,target)||protocol::recovery::has_unresolved(target){
                return "Direction not saved: active or retained project work must settle first. Its original authority remains unchanged.".into();
            }
            match protocol::direction::write_snapshot(
                target,
                &protocol::direction::Snapshot {
                    authoritative: expected,
                    legacy: expected_legacy,
                },
                &content,
            ) {
                Ok(()) => {
                    desk_runtime(delegate, target, |runtime| {
                        runtime.direction = content;
                        runtime.status = Some("Direction updated by approved Desk proposal".into());
                        if let Some(handle) = &runtime.agent {
                            handle.list_changes();
                        }
                    });
                    *admitted=Some(target.to_string_lossy().into_owned());
                    "Direction saved to PROJECT_DIRECTION.md".into()
                }
                Err(e) => format!("Not saved: {e}"),
            }
        }
        Proposal::Dispatch { action, prompt, expected_direction, expected_revision, .. } => {
            ensure_workspace_runtime(delegate,target);
            desk_runtime(delegate, target, |runtime| {
                if busy(runtime) {
                    return "Not dispatched: workspace is busy".into();
                }
                if runtime.agent.is_none() {
                    start_runtime(runtime);
                }
                let queued = match action {
                    DispatchAction::Build => {
                        begin_discovery_linked(runtime, true, prompt.as_deref(), Some(id))
                    }
                    DispatchAction::Maintain => {
                        begin_discovery_linked(runtime, false, prompt.as_deref(), Some(id))
                    }
                    DispatchAction::Task => runtime.agent.as_ref().is_some_and(|h| {
                        prompt.as_deref().is_some_and(|p| {
                            let authority=if let Some(guard)=direct_guard.clone(){protocol::desk::TaskAuthority::Foreground{guard}}
                            else if let Some(scope)=scope.clone(){protocol::desk::TaskAuthority::Standing{scope}}
                            else{protocol::desk::TaskAuthority::Reviewed};
                            h.run_desk_task(id, action, "Desk task", p, authority)
                        })
                    }),
                    DispatchAction::Auto => begin_auto_linked(runtime, Some(id), scope,foreground),
                    DispatchAction::Complete => if let Authority::Foreground{paths,bounded_outcome,resume,..}=&authority {prompt.as_deref().is_some_and(|p|workflow::begin_objective(runtime,id,p,paths.clone(),*bounded_outcome,expected_direction.as_deref(),expected_revision.as_ref(),resume.as_ref()))}else{false},
                    DispatchAction::Verify=>protocol::action_history::DiscoveryBasis::capture(target).filter(|b|b.direction.authoritative==expected_direction&&Some(&b.revision)==expected_revision.as_ref()).is_some_and(|basis|runtime.agent.as_ref().is_some_and(|h|h.run_verification(id,basis,false))),
                };
                if queued {
                    if action==DispatchAction::Complete && !runtime.auto.active {return runtime.status.clone().unwrap_or_else(||"Project objective paused.".into());}
                    runtime.dispatch_pending = true;
                    runtime.notice = None;
                    if matches!(action,DispatchAction::Task|DispatchAction::Auto|DispatchAction::Complete){*admitted=Some(target.to_string_lossy().into_owned());}
                    format!(
                        "Dispatched {} to {}",
                        action.label(),
                        target.file_name().unwrap_or_default().to_string_lossy()
                    )
                } else {
                    format!(
                        "Not dispatched: {}",
                        runtime.status.as_deref().unwrap_or("worker unavailable")
                    )
                }
            })
            .unwrap_or_else(|| "Not dispatched: worker unavailable".into())
        }
    }
}
/// Review completion may hand one approved proposal to an existing workspace runtime.
/// Record the standing authorization and consume one-use grants *before* the effect.
fn finish_review(
    delegate: &AppDelegate,
    root: &Path,
    run: ProactiveRun,
    proposals: Vec<(String, Proposal)>,
) {
    if run.failed {
        return;
    }
    for (id, proposal) in proposals {
        let Proposal::Dispatch { action, prompt, .. } = &proposal else {
            continue;
        };
        let Ok(target) = proposal.target() else {
            continue;
        };
        if target_busy(delegate, &target)
            || matches!(action, DispatchAction::Task | DispatchAction::Auto)
                && protocol::recovery::has_unresolved(&target)
        {
            continue;
        }
        let Some(observation) = run
            .evidence
            .iter()
            .find(|o| o.workspace == proposal.workspace())
        else {
            continue;
        };
        let ivars = delegate.ivars();
        let mut control = ivars.desk_control.borrow_mut();
        control.policy = desk_policy::load(root, "policy.json");
        let Some(grant) = control.policy.grant_for(
            &target,
            *action,
            prompt.as_deref(),
            observation,
            &control.review,
        ) else {
            continue;
        };
        // Never run again from old evidence after the underlying workspace changes.
        let current_revision = protocol::revision::capture(&target);
        if protocol::direction::read(&target).map(|d| d.text) != observation.snapshot.direction
            || current_revision != observation.snapshot.revision
        {
            // The standing grant authorizes this type of review, not stale evidence.
            // Resolve this old card without dispatch and request a new coherent observation.
            drop(control);
            let receipt = Event::DeskDecision {
                admitted_workspace:None,
                proposal_id: id.clone(),
                outcome: "Not dispatched: workspace changed during review; checking the new state."
                    .into(),
            };
            let _ = update_desk_receipt(delegate, root, &run.session, &receipt, &proposal);
            let mut poll = ivars.evidence.borrow_mut();
            poll.last = None;
            poll.latest.clear();
            poll.discard_pending = poll.rx.is_some();
            continue;
        }
        if proposal.validate_dispatch(&target).is_err() {
            continue;
        }
        if matches!(action, DispatchAction::Task | DispatchAction::Auto)
            && current_revision.is_none()
        {
            continue;
        }
        let receipt = Event::DeskDecision {
            admitted_workspace:None,
            proposal_id: id.clone(),
            outcome: "Approved by standing permission — dispatch not yet confirmed".into(),
        };
        if update_desk_receipt(delegate, root, &run.session, &receipt, &proposal).is_err() {
            continue;
        }
        control.review.attempts.push(DispatchReceipt {
            grant_id: grant.id.clone(),
            workspace: grant.workspace.clone(),
            action: *action,
            evidence_id: observation.id,
            approval_id: id.clone(),
        });
        if desk_policy::save(root, "review.json", &control.review).is_err() {
            continue;
        }
        let scope =
            grant
                .expected_direction
                .as_ref()
                .map(|direction| protocol::task_scope::Scope {
                    authorization_id: id.clone(),
                    grant_id: grant.id.clone(),
                    expected_revision: current_revision.clone(),
                    workspace: grant.workspace.clone(),
                    direction: direction.clone(),
                    editable_paths: grant.editable_paths.clone(),
                });
        drop(control);
        let outcome = execute(delegate, proposal.clone(), &target, &id, Authority::Standing(Box::new(scope)));
        let result = Event::DeskDecision {
            admitted_workspace:None,
            proposal_id: id,
            outcome: format!("{outcome} · standing permission"),
        };
        let _ = update_desk_receipt(delegate, root, &run.session, &result, &proposal);
    }
}
/// Replay durable approved Direction writes exactly once after the target is idle.
/// A changed document is a refusal, never a silent overwrite. No model call.
fn apply_queued_directions(delegate: &AppDelegate, root: &Path) -> bool {
    {
        let mut control = delegate.ivars().desk_control.borrow_mut();
        if control
            .last_queue_check
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
        {
            return false;
        }
        control.last_queue_check = Some(std::time::Instant::now());
    }
    if desk_runtime(delegate, root, |r| busy(r)).unwrap_or(false) {
        return false;
    }
    const QUEUE_NOTICE:&str="Saved Direction queue is unavailable because its local authority journal could not be read. No queued change was applied.";
    let queued=match protocol::action_history::queued_directions(root){
        Ok(items)=>items,
        Err(error)=>{
            let first={let mut control=delegate.ivars().desk_control.borrow_mut();let first=!control.queue_unreadable;control.queue_unreadable=true;first};
            if first{
                eprintln!("Direction replay paused: {error}");
                desk_runtime(delegate,root,|r|r.notice=Some(QUEUE_NOTICE));
            }
            return first;
        },
    };
    let recovered={let mut control=delegate.ivars().desk_control.borrow_mut();std::mem::take(&mut control.queue_unreadable)};
    if recovered{desk_runtime(delegate,root,|r|if r.notice==Some(QUEUE_NOTICE){r.notice=None;});}
    let mut changed = recovered;
    for item in queued {
        let Proposal::Direction { content, .. } = &item.proposal else {
            continue;
        };
        let mut admitted=None;
        let outcome = match item.proposal.target() {
            Ok(target) => {
                if target_busy(delegate, &target) || protocol::recovery::has_unresolved(&target) {
                    continue;
                }
                // A runtime without our own live worker may be owned by another app.
                let own_worker=desk_runtime(delegate,&target,|r|r.agent.is_some()).unwrap_or(false);
                let _lease=if own_worker {None}else{match protocol::lease::acquire(&target){Ok(lease)=>Some(lease),Err(_)=>continue}};
                if protocol::direction::read_authoritative(&target)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(content)
                {
                    "Direction saved to PROJECT_DIRECTION.md (already exact approved bytes).".into()
                } else {
                    execute_with_admission(
                        delegate,
                        item.proposal.clone(),
                        &target,
                        &item.proposal_id,
                        Authority::Reviewed,
                        &mut admitted,
                    )
                }
            }
            Err(error) => format!("Queued Direction not saved: {error}"),
        };
        let event = Event::DeskDecision {
            // A queued foreground acceptance already has its exact native
            // admission receipt. Replay is not another human authorization.
            admitted_workspace:None,
            proposal_id: item.proposal_id.clone(),
            outcome,
        };
        let _ = update_desk_receipt(delegate, root, &item.session, &event, &item.proposal);
        changed = true;
    }
    changed
}
/// A linked Auto run spans many discovery/implementation turns. Only the
/// workflow transition that actually stops it emits a final receipt.
pub(super) fn finish_auto_outcome(state:&mut WorkspaceRuntime,turn:Option<u64>){
    let (Some(id),Some(workspace),Some(root))=(state.auto.desk_id.as_deref(),state.workspace.as_ref(),protocol::desk::root()) else{return;};
    let mut runs=protocol::action_history::runs(&root);
    let Some(run)=runs.iter_mut().rev().find(|r|r.proposal_id==id && Path::new(&r.workspace)==workspace && turn.is_none_or(|t|r.turn==t))else{return;};
    if run.workflow_end.is_some(){return;}
    run.workflow_end=Some(state.status.clone().unwrap_or_else(||if run.phase==protocol::action_history::RunPhase::Cancelled{"Auto cancelled.".into()}else{"Auto paused; inspect the linked result.".into()}));
    if protocol::action_history::record_run(&root,run).is_ok(){state.auto.desk_id=None;state.outcome_ready=true;}
}

fn short_text(s:&str,max:usize)->String{s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()}

/// No second model interpretation of a check's process exit. Both visible
/// and historical receipts use the same actual observation and paired output.
fn original_verification_request(id:&str,proposal:&Proposal)->Option<String>{
    let root=protocol::desk::root()?;
    let decisions=protocol::action_history::read_decisions(&root).ok()?;
    let decision=decisions.iter().rev().find(|d|d.proposal_id==id&&&d.proposal==proposal)?;
    let events=session::strict_session_events(&root,&decision.session)?;
    exact_verification_request(&events,id,proposal)
}
fn exact_verification_request(events:&[Event],id:&str,proposal:&Proposal)->Option<String>{
    let mut origins=events.iter().filter_map(|e|match e{
        Event::DeskEffectRequested{proposal_id,turn_id,effect:ForegroundEffect::Proposal{proposal:requested,..},invocation_id,..} if proposal_id==id&&requested.as_ref()==proposal&&!invocation_id.is_empty()=>Some(*turn_id),
        _=>None,
    });
    let turn=origins.next()?;if origins.next().is_some(){return None;}
    let mut humans=events.iter().filter_map(|e|match e{Event::DeskForegroundUser{turn_id,prompt}if *turn_id==turn&&!prompt.trim().is_empty()=>Some(prompt),_=>None});
    let human=humans.next()?;if humans.next().is_some(){return None;}
    let Proposal::VerifyWorkspace{workspace,exact_command,..}=proposal else{return None;};
    let mut assessments=events.iter().filter_map(|e|match e{
        Event::DeskConversationAssessed{turn_id,assessment}if *turn_id==turn=>Some(assessment),
        _=>None,
    });
    let assessment=assessments.next();
    let single=assessments.next().is_none()&&assessment.is_some_and(|a|
        a.single_verification_request&&a.verify_for.len()==1&&a.verify_for[0]==*workspace
        &&a.action_for.is_empty()&&a.evidence_for.is_empty()&&a.evidence_needs.is_empty()
        &&a.planning_for.is_empty()&&a.stop_for.is_empty()&&a.register_for.is_empty()
        &&a.lookup_for.is_empty()&&!a.lookup_receipts&&!a.portfolio_status&&!a.readback&&a.lift_for.is_empty()
    );
    if single{return Some(human.clone());}
    // Mixed or older turns may contain unrelated human information. Only
    // an exact already-pinned literal command can cross this provider
    // boundary; no broad sentence or model-reconstructed intent is sent.
    exact_command.as_ref().filter(|command|!command.is_empty()&&human.contains(command.as_str())).cloned()
}
fn temporary_check_detail(run:&protocol::action_history::Run,events:&[Event],local_diagnostic:bool)->String{
    use protocol::evidence::{CheckOutcome,temporary_attempts};
    let attempts=temporary_attempts(events,run.turn);
    if let Some(first)=attempts.first().filter(|a|a.passed==Some(false)){
        let diagnosis=events.iter().find_map(|e|match e{
            Event::TemporaryCheckDiagnosis{turn_id,first_command,reason,followup_command}if *turn_id==run.turn&&Some(first_command)==first.command.as_ref()=>Some((reason,followup_command)),
            _=>None,
        });
        if attempts.len()>1||diagnosis.is_some(){
            let mut detail=format!("Initial temporary check: {} ",first.outcome().temporary_summary());
            if local_diagnostic{
                if let Some(command)=first.command.as_deref(){
                    if let Some(output)=protocol::evidence::verification_diagnostic(events,run.turn,command){detail.push_str(&format!("Actual initial output (diagnostic data): {output}. "));}
                }
            }
            if let Some((reason,followup))=diagnosis{
                detail.push_str("The initial unsuccessful result was retained after diagnostic review. ");
                if local_diagnostic{detail.push_str(&format!("Worker's diagnostic assessment (not an assertion verdict): {}. ",short_text(reason,480)));}
                if followup.is_some()&&attempts.len()==1{detail.push_str("No actual follow-up result was recorded. ");}
            }
            if let Some(second)=attempts.get(1){
                if run.phase==protocol::action_history::RunPhase::Finished{
                    detail.push_str(&format!("Separate follow-up: {}",second.outcome().temporary_summary()));
                }else{detail.push_str("Separate follow-up was interrupted; no completed passing result was confirmed.");}
                if local_diagnostic&&second.passed!=Some(true){if let Some(output)=second.command.as_deref().and_then(|c|protocol::evidence::verification_diagnostic(events,run.turn,c)){detail.push_str(&format!(" Actual follow-up output (diagnostic data): {output}"));}}
            }
            return detail;
        }
    }
    let observation=run.check.as_ref();
    let outcome=CheckOutcome::observed(observation.and_then(|c|c.passed),observation.and_then(|c|c.revision.as_ref()));
    let diagnostic=if !local_diagnostic||outcome==CheckOutcome::Passed{None}else{
        observation.and_then(|c|c.command.as_deref()).and_then(|command|protocol::evidence::verification_diagnostic(events,run.turn,command))
    };
    let terminal=if run.phase==protocol::action_history::RunPhase::Finished{outcome.temporary_summary().to_owned()}
        else{format!("Temporary confined verification did not finish (worker {}). Native check observation: {:?}. No completed passing result was confirmed.",run.phase,outcome)};
    format!("{terminal}{}",diagnostic.map_or(String::new(),|text|format!(" Actual check output (diagnostic data): {text}")))
}

// Saved-check output is local evidence, not Desk provider context. Require
// the exact linked worker turn and saved observation, not an arbitrary exec.
fn saved_failure_diagnostic(run:&protocol::action_history::Run,events:&[Event])->Option<String>{
    let check=run.check.as_ref().filter(|c|c.passed==Some(false))?;
    let command=check.command.as_deref()?;
    let (at,observed)=events.iter().enumerate().rev().find_map(|(at,e)|match e{
        Event::VerificationObserved{turn_id,command:exact,passed,revision,temporary,..}
            if *turn_id==run.turn&&exact==command=>Some((at,!temporary&&!*passed&&revision==&check.revision)),
        _=>None,
    })?;
    if !observed{return None;}
    protocol::evidence::verification_diagnostic(&events[..at],run.turn,command).filter(|output|!output.trim().is_empty())
}

/// The user sees the local worker's exact result; no additional LLM round and
/// no raw worker text forwarded into the Desk provider's history.
fn job_message(run:&protocol::action_history::Run,events:&[Event],auto_verified:usize)->String{
    let project=Path::new(&run.workspace).file_name().unwrap_or_default().to_string_lossy();
    let title=run.action.label();
    let mut findings=String::new();
    let plan=linked_plan(run,events);
    let mut commit_error=None;
    let mut failure=None;
    for e in events{
        match e{
            Event::AssistantDelta{turn_id,text} if *turn_id==run.turn=>findings.push_str(text),
            Event::CommitResult{error:Some(error),..}=>commit_error=Some(error),
            Event::TurnFailed{turn_id,error} if *turn_id==run.turn=>failure=Some(error),
            _=>{}
        }
    }
    let verified=run.verified_commit();
    if run.action==DispatchAction::Verify&&run.discovery_mode==Some(protocol::planning::Mode::Verification){
        return format!("{project}: {title}. {} No implementation, Direction change, milestone advance or commit was performed.",temporary_check_detail(run,events,true));
    }
    let detail=if run.phase==protocol::action_history::RunPhase::Cancelled {"Cancelled; existing edits are preserved for review.".into()}
    else if run.phase==protocol::action_history::RunPhase::Failed {format!("Failed: {}",failure.map_or("inspect worker result".into(),|e|short_text(e,300)))}
    else if run.phase!=protocol::action_history::RunPhase::Finished {"Interrupted or not confirmed; no completed result is recorded.".into()}
    else if run.action==DispatchAction::Verify{
        let kind="Saved verification";
        if events.iter().any(|e|matches!(e,Event::MilestoneAdvanced{turn_id} if *turn_id==run.turn)){"Saved verification passed; milestone advanced. No implementation or commit was performed.".into()}
        else if run.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.revision.is_some()){format!("{kind} passed at the tested revision. No implementation, Direction change or commit was performed.")}
        else if run.check.as_ref().is_some_and(|c|c.passed==Some(false)){format!("{kind} failed. No milestone advanced or commit was performed.")}
        else{format!("{kind} did not execute an actual check. No implementation, Direction change or commit was performed.")}
    }
    else if verified {format!("Verification passed and changes were committed ({}).",run.commit.as_deref().unwrap_or_default())}
    else if let Some(error)=commit_error {format!("{}Commit blocked: {}. Inspect the preserved changes.",if run.check.as_ref().is_some_and(|c|c.passed==Some(true)){"Verification passed. "}else{""},short_text(error,260))}
    else if let Some(section)=plan.as_ref().and_then(LinkedPlan::section){format!("Roadmap ready for review. {} No implementation was performed.",short_text(&section,360))}
    else if let Some((title,desc))=plan.as_ref().and_then(LinkedPlan::work){format!("Discovery found a next step: {title}. {} It is waiting for a decision; no implementation was performed.",short_text(&desc,360))}
    else if let Some(forks)=plan.as_ref().and_then(LinkedPlan::choices){
        let questions=forks.iter().map(|f|format!("{} Options: {}.",f.question,f.options.iter().map(|o|format!("{} — {}",o.label,short_text(&o.detail,160))).collect::<Vec<_>>().join(" / "))).collect::<Vec<_>>().join(" ");
        format!("Discovery is waiting for a product decision: {questions} You can answer naturally with your choices. No implementation was performed.")
    }
    else if let Some(LinkedPlan::Typed(protocol::planning::Result::Verification{command,purpose,requires_trusted:true,..}))=&plan{format!("The proposed check needs normal-account access, including possible external resources. Purpose: {}. Exact command: `{}`. Is that okay?",short_text(purpose,240),command)}
    else if let Some(LinkedPlan::Typed(protocol::planning::Result::Advance{evidence}))=&plan{format!("Milestone ready for transition review: {}.",short_text(evidence,300))}
    else if let Some(LinkedPlan::Typed(protocol::planning::Result::NoWork{summary}))=&plan{format!("No work proposed: {}.",short_text(summary,300))}
    else if matches!(run.action,DispatchAction::Build|DispatchAction::Maintain){format!("Discovery finished without implementation. {}",short_text(&findings,400))}
    else if run.check.as_ref().is_some_and(|c|c.passed==Some(false)){"Verification failed; no verified commit is recorded.".into()}
    else if run.check.as_ref().is_some_and(|c|c.passed==Some(true)){"Verification passed, but no verified commit is recorded. Review the changes.".into()}
    else {"Turn ended without a verified commit; inspect the result.".into()};
    if matches!(run.action,DispatchAction::Auto|DispatchAction::Complete) {
        format!("{project}: Auto stopped. {} {detail} {auto_verified} step(s) have verified commits.",run.workflow_end.as_deref().unwrap_or("Workflow continuation was not confirmed."))
    }else{format!("{project}: {title}. {detail}")}
}

/// A crash can land after the exact authorized CAS, but before the worker's
/// success event. Report the observed persisted transition without inventing a
/// successful terminal turn or asserting a later workspace revision was tested.
fn observed_advanced_after_interruption(d:&protocol::action_history::Decision,run:&protocol::action_history::Run,workspace:&Path)->bool{
    if run.phase.terminal()||run.action!=DispatchAction::Verify||d.continuation_of.is_none(){return false;}
    let Proposal::Direction{content,expected:Some(before),expected_legacy:None,..}=&d.proposal else{return false;};
    let Some(check)=run.check.as_ref()else{return false;};
    let Some(basis)=run.discovery_basis.as_ref()else{return false;};
    check.passed==Some(true)&&check.revision.as_ref()==Some(&basis.revision)
        &&basis.direction.authoritative.as_ref()==Some(before)
        &&check.command==protocol::task_scope::verify_command(before)
        &&protocol::milestones::advance(before).as_ref()==Some(content)
        &&protocol::direction::read_authoritative(workspace).ok().flatten().as_ref()==Some(content)
}
/// A deliberately removed conversation cannot receive another chat receipt.
/// Distinguish a missing immediate session directory from an existing broken
/// log, inaccessible sessions root, or unsettled worker identity.
fn terminal_origin_missing(root:&Path,session_id:&str,live:bool,objective:Option<&protocol::action_history::Objective>,latest_run:Option<&protocol::action_history::Run>,dispatched:bool)->bool{
    if live||objective.is_some_and(|o|o.stage.active()||o.stage==protocol::action_history::ObjectiveStage::Queued)
        ||latest_run.is_some_and(|r|!r.phase.terminal())
        ||latest_run.is_none()&&dispatched&&objective.is_none(){return false;}
    let mut components=Path::new(session_id).components();
    if !matches!(components.next(),Some(std::path::Component::Normal(_)))||components.next().is_some(){return false;}
    let sessions=protocol::desk::sessions(root);
    if !sessions.symlink_metadata().is_ok_and(|m|m.is_dir()){return false;}
    matches!(sessions.join(session_id).symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}
fn deliver_job_outcomes(delegate:&AppDelegate,root:&Path)->bool{
    let ivars=delegate.ivars();
    let (first,fresh)={let mut c=ivars.desk_control.borrow_mut();let retry=c.outcome_retry.is_some_and(|t|t<=std::time::Instant::now());if retry{c.outcome_retry=None;}let first=!c.outcomes_initialized;(first,(first&&c.outcome_retry.is_none())||retry)};
    let retry=||{let mut c=ivars.desk_control.borrow_mut();c.outcome_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));};
    let changed={let mut active=ivars.state.borrow_mut();std::mem::take(&mut active.outcome_ready)};
    let mut triggered=fresh||changed;
    for r in ivars.background.borrow_mut().values_mut(){triggered|=std::mem::take(&mut r.outcome_ready);}
    if !triggered{return false;}
    // One originating decision per job. Only new, explicitly subscribed user
    // actions are routed; old and optional proactive reviews remain quiet.
    let mut latest=std::collections::BTreeMap::new();
    let mut dispatched=std::collections::BTreeSet::new();
    let Ok(decisions)=protocol::action_history::read_decisions(root)else{retry();return false;};
    for d in decisions{if d.notify&&(d.outcome.starts_with("Dispatched ")||d.outcome.contains(". Dispatched ")){dispatched.insert(d.proposal_id.clone());}latest.insert(d.proposal_id.clone(),d);}
    let (Ok(runs),Ok(objectives))=(protocol::action_history::read_runs(root),protocol::action_history::read_objectives(root))else{retry();return false;};
    let mut dirty=false;let mut startup_reconciled=true;
    for (id,d) in latest {
        if !first&&(!d.notify||ivars.desk_control.borrow().delivered_outcomes.contains(&id)){continue;}
        // Restore an exact missing foreground chat receipt from the durable
        // journal only on startup. Do not infer effects from assistant prose.
        let origin_busy=desk_runtime(delegate,root,|r|r.active_session.as_deref()==Some(d.session.as_str())&&busy(r)).unwrap_or(false);
        if origin_busy{
            if first{startup_reconciled=false;}
            if first||d.notify{retry();}
            continue;
        }
        let Some(events)=session::strict_session_events(root,&d.session)else{
            let latest_run=runs.iter().rev().find(|r|r.proposal_id==id&&r.workspace==d.workspace);
            let objective=objectives.iter().find(|o|o.id==id);
            if terminal_origin_missing(root,&d.session,target_busy(delegate,Path::new(&d.workspace)),objective,latest_run,dispatched.contains(&id)){
                // Do not reconstruct a deleted thread or spin forever trying
                // to append to it. Durable project history remains intact.
                ivars.desk_control.borrow_mut().delivered_outcomes.insert(id.clone());
                continue;
            }
            if first{startup_reconciled=false;}
            if first||d.notify{retry();}
            continue;
        };
        if first&&events.iter().any(|e|matches!(e,Event::DeskEffectRequested{proposal_id,..}if proposal_id==&id))
            &&!events.iter().any(|e|matches!(e,Event::DeskDecision{proposal_id,..}if proposal_id==&id)){
            let receipt=Event::DeskDecision{proposal_id:id.clone(),outcome:d.outcome.clone(),admitted_workspace:None};
            if session::append_desk_event(root,&d.session,&receipt).is_ok(){
                desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&receipt);});dirty=true;
            }else{startup_reconciled=false;retry();continue;}
        }
        if !d.notify || ivars.desk_control.borrow().delivered_outcomes.contains(&id){continue;}
        if events.iter().any(|e|matches!(e,Event::DeskJobOutcome{proposal_id,..}if proposal_id==&id)){
            ivars.desk_control.borrow_mut().delivered_outcomes.insert(id.clone());
            continue;
        }
        let originating_request=events.iter().find_map(|e|match e{
            Event::DeskEffectRequested{turn_id,proposal_id,..}if proposal_id==&id=>Some(*turn_id),_=>None
        }).and_then(|id|events.iter().find_map(|e|match e{
            Event::TurnStarted{turn_id,prompt}if *turn_id==id=>Some(prompt.clone()),_=>None
        }));
        let workspace=Path::new(&d.workspace);
        let objective=objectives.iter().find(|o|o.id==id);
        let live=target_busy(delegate,workspace);
        if objective.is_some_and(|o|o.stage.active()||o.stage==protocol::action_history::ObjectiveStage::Queued)||(objective.is_some()&&live){continue;}
        let linked:Vec<_>=runs.iter().filter(|r|r.proposal_id==id&&r.workspace==d.workspace).collect();
        if linked.is_empty(){
            if let Some(o)=objective.filter(|o|!o.stage.active()&&o.stage!=protocol::action_history::ObjectiveStage::Queued){
                let message=format!("{}: {}",workspace.file_name().unwrap_or_default().to_string_lossy(),o.detail);
                let model_receipt=format!("{}: objective {:?}. No worker run started. {}",workspace.file_name().unwrap_or_default().to_string_lossy(),o.stage,o.detail);
                if session::append_job_outcome_once(root,&d.session,&id,&message,&model_receipt,None,None).unwrap_or_else(|_|{retry();false}){
                    let event=Event::DeskJobOutcome{proposal_id:id.clone(),message,model_receipt,artifacts:None,saved_check_error:None};
                    desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&event);});dirty=true;
                }
                continue;
            }
            if !dispatched.contains(&id){continue;}
        }
        let Some(run)=linked.last() else{
            // App crash before worker acknowledged: do not invent a terminal result.
            if !live && session::append_job_outcome_once(root,&d.session,&id,&format!("{}: Dispatch was recorded but the worker never confirmed it; inspect before retrying.",workspace.file_name().unwrap_or_default().to_string_lossy()),"Dispatch recorded; no worker confirmation.",None,None).unwrap_or_else(|_|{retry();false}) {
                let event=Event::DeskJobOutcome{proposal_id:id.clone(),message:format!("{}: Dispatch was recorded but the worker never confirmed it; inspect before retrying.",workspace.file_name().unwrap_or_default().to_string_lossy()),model_receipt:"Dispatch recorded; no worker confirmation.".into(),artifacts:None,saved_check_error:None};
                desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&event);});dirty=true;
            }
            continue;
        };
        if live && (matches!(run.action,DispatchAction::Auto|DispatchAction::Complete)||!run.phase.terminal()){continue;}
        if !run.phase.terminal() && !live && workspace.is_dir() && protocol::lease::acquire(workspace).is_err(){
            ivars.desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));
            continue;
        }
        let Some(events)=session::strict_session_events(workspace,&run.session)else{retry();continue;};
        // Choose exact worker turn segment, including CommitResult which has no turn ID.
        let mut matching=Vec::new();let mut inside=false;
        for e in events{
            if let Event::TurnStarted{turn_id,..}=&e{inside=*turn_id==run.turn;}
            if inside {
                let terminal=matches!(&e,Event::TurnCompleted{turn_id}|Event::TurnFailed{turn_id,..}|Event::TurnCancelled{turn_id}if *turn_id==run.turn);
                matching.push(e);
                if terminal{break;}
            }
        }
        let mut verified=std::collections::BTreeSet::new();
        for r in &linked{
            if r.verified_commit(){verified.insert((r.session.clone(),r.turn));}
        }
        let observed_advanced=!live&&observed_advanced_after_interruption(&d,run,workspace);
        let failure_evidence=if run.check.as_ref().is_some_and(|c|c.passed==Some(false)){
            if protocol::recovery::has_unresolved(workspace){" Actual verification FAILED; no verified commit for this request. Pending edits are preserved and unverified."}else{" Actual verification FAILED; no verified commit for this request."}
        }else{""};
        let retained_verified=protocol::recovery::sole_pending(workspace).ok().flatten().is_some_and(|(_,p)|p.task_id.as_deref()==Some(&id)&&p.verified_uncommitted.is_some()&&p.verified_uncommitted.as_ref()==protocol::revision::capture(workspace).as_ref());
        let step_label=if retained_verified{"verified committed implementation step(s)"}else{"verified implementation step(s)"};
        let artifacts=objective.filter(|o|o.bounded_outcome&&o.stage==protocol::action_history::ObjectiveStage::Completed)
            .and_then(|_|protocol::evidence::verified_commit_files(workspace,run))
            .and_then(|files|Some(protocol::evidence::RecordedArtifacts{workspace:d.workspace.clone(),verified_revision:run.check.as_ref()?.committed_revision.clone()?,public_changed_file_count:files.len(),changed_files:files.into_iter().take(12).collect()}));
        let message=if let Some(o)=objective.filter(|o|o.bounded_outcome&&o.stage==protocol::action_history::ObjectiveStage::Completed){
            let request=originating_request.as_deref().unwrap_or(&o.goal);
            let label=short_text(request,240);
            let label=if request.chars().count()>240{format!("{label}…")}else{label};
            let files=artifacts.as_ref().filter(|a|!a.changed_files.is_empty()).map(|a|{
                let extra=a.public_changed_file_count.saturating_sub(3);
                let names=a.changed_files.iter().take(3).map(|name|{
                    let short=short_text(name,120);if name.chars().count()>120{format!("{short}…")}else{short}
                }).collect::<Vec<_>>().join(", ");
                format!(" Changed: {}{}.",names,if extra>0{format!(" and {extra} more")}else{String::new()})
            }).unwrap_or_default();
            format!("{}: {} Request: “{label}”{files}{failure_evidence}",workspace.file_name().unwrap_or_default().to_string_lossy(),o.detail)
        }else if let Some(o)=objective{format!("{}: {} {} {step_label}.{}{failure_evidence}",workspace.file_name().unwrap_or_default().to_string_lossy(),o.detail,verified.len(),if let Some(decision)=objective_decision_detail(run,&matching){format!(" {decision}")}else if let Some(error)=run.commit_error.as_deref(){format!(" {}Commit blocked: {}.",if run.check.as_ref().is_some_and(|c|c.passed==Some(true)){"Saved verification passed. "}else{""},short_text(error,200))}else{String::new()})}else if observed_advanced{format!("{}: Verify was interrupted before a terminal receipt, but the saved check passed and current Direction already reflects the exact authorized milestone advance. No commit was confirmed.",workspace.file_name().unwrap_or_default().to_string_lossy())}else{job_message(run,&matching,verified.len())};
        let saved_diagnostic=saved_failure_diagnostic(run,&matching);
        let message=match &saved_diagnostic{
            Some(output)=>format!("{message} Saved check output (diagnostic only): {output}"),
            None=>message,
        };
        let local_evidence=if saved_diagnostic.is_some(){" The job receipt shows the exact saved-check output locally."}else{""};
        let plan=if run.phase==protocol::action_history::RunPhase::Finished{linked_plan(run,&matching)}else{None};
        let proposed=plan.as_ref().is_some_and(|p|p.section().is_some()||p.work().is_some());
        let blocked=run.commit_error.is_some()||matching.iter().any(|e|matches!(e,Event::CommitResult{error:Some(_),..}));
        let forks=plan.as_ref().and_then(LinkedPlan::choices);
        let choice=forks.is_some();
        let stage=if let Some(o)=objective{format!("objective {:?}: {}; {} {step_label}",o.stage,o.detail,verified.len())}else if matches!(run.action,DispatchAction::Auto|DispatchAction::Complete){format!("workflow stopped after {} verified step(s); last worker turn {}",verified.len(),run.phase)}
            else if matches!(run.action,DispatchAction::Build|DispatchAction::Maintain){format!("discovery {}",run.phase)}else{run.phase.to_string()};
        let choices=forks.map_or(String::new(),|forks|format!(" Pending choice job {id}: {}",forks.iter().enumerate().map(|(i,f)|format!("Question {}: {}. Options: {}.",i+1,short_text(&f.question,160),f.options.iter().enumerate().map(|(j,o)|format!("{}: {} — {}",j+1,short_text(&o.label,100),short_text(&o.detail,140))).collect::<Vec<_>>().join("; "))).collect::<Vec<_>>().join(" ")));
        let roadmap=if objective.is_some_and(|o|o.bounded_outcome)||objective.is_some()&&!choice&&!matches!(plan,Some(LinkedPlan::Typed(protocol::planning::Result::Advance{..}))){String::new()}else{plan.as_ref().map_or(String::new(),|p|if p.section().is_some(){format!(" Exact pending roadmap job {id}.")}else if let Some((title,description))=p.work(){format!(" Exact pending task job {id}: {} — {}.",short_text(&title,100),short_text(&description,260))}else if matches!(p,LinkedPlan::Typed(protocol::planning::Result::Advance{..})){format!(" Exact pending milestone transition job {id}.")}else{String::new()})};
        let check_decision=if let (Some(_),Some(LinkedPlan::Typed(protocol::planning::Result::Verification{command,purpose,requires_trusted:true,..})))=(objective,&plan){format!(" Pending exact trusted verification job {id}. Purpose: {purpose}. Exact command: {command}. Only the native Allow this check control can grant broader account access; no model action can grant it.")}else{String::new()};
        let verify_label=if run.action==DispatchAction::Verify&&run.discovery_mode==Some(protocol::planning::Mode::Verification){"Temporary confined Verify"}else{run.action.label()};
        let model_receipt=if run.action==DispatchAction::Verify&&run.discovery_mode==Some(protocol::planning::Mode::Verification){
            format!("{}: {} {}. This was a temporary confined check, not saved verification authority. No implementation, ownership, Direction, milestone or commit changed.",workspace.file_name().unwrap_or_default().to_string_lossy(),stage,temporary_check_detail(run,&matching,false))
        }else{format!("{}: {} {}. Last turn check {:?}; verified commit {:?}. {}{failure_evidence}{local_evidence}{choices}{roadmap}{check_decision}",
            workspace.file_name().unwrap_or_default().to_string_lossy(),verify_label,stage,
            run.check.as_ref().and_then(|c|c.passed),run.check.as_ref().and_then(|c|c.committed_revision.as_ref()).map(|v|v.head.as_str()),
            if observed_advanced{"Worker interrupted after a recorded passing check; current Direction matches the exact authorized advance. No terminal/commit confirmation."}else if run.action==DispatchAction::Verify&&matching.iter().any(|e|matches!(e,Event::MilestoneAdvanced{turn_id}if *turn_id==run.turn)){"Saved verification passed and milestone advanced; no implementation or commit."}else if blocked{"Commit was blocked; existing changes need review."}else if choice||(proposed&&objective.is_none()){"Discovery awaits a product/work decision; no implementation in that turn."}else{""})};
        if session::append_job_outcome_once(root,&d.session,&id,&message,&model_receipt,artifacts.clone(),saved_diagnostic.as_deref()).unwrap_or_else(|_|{retry();false}){
            ivars.desk_control.borrow_mut().delivered_outcomes.insert(id.clone());
            let event=Event::DeskJobOutcome{proposal_id:id,message,model_receipt,artifacts,saved_check_error:saved_diagnostic};
            desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&event);});
            dirty=true;
        }
    }
    if first&&startup_reconciled{let mut control=ivars.desk_control.borrow_mut();if control.outcome_retry.is_none(){control.outcomes_initialized=true;}}
    dirty
}

fn same_active_work(runtime:&WorkspaceRuntime,active:&protocol::desk::ActiveWork)->bool{
    if let Some(id)=&active.auto_id{runtime.auto.desk_id.as_ref()==Some(id)&&runtime.auto.active}
    else {active.session.is_some()&&active.turn.is_some()&&runtime.active_session==active.session&&runtime.streaming_turn==active.turn}
}

/// Resolve the real host action while the originating Desk worker waits for its
/// exact typed result; no model predicts an effect which has not occurred.
fn foreground_proposal_allowed(proposal:&Proposal)->bool{
    match proposal {
        Proposal::RegisterWorkspace{workspace,identity}=>workspace==&identity.path,
        Proposal::VerifyWorkspace{..}=>proposal.verification_mode_valid(),
        Proposal::CreateWorkspace{direction,..}=>direction.strip_prefix("## Goal\n").and_then(|d|d.strip_suffix('\n')).is_some_and(|goal|!goal.trim().is_empty()&&!goal.contains('\n')),
        Proposal::Dispatch{action:DispatchAction::Build|DispatchAction::Maintain,..}=>true,
        Proposal::Dispatch{action:DispatchAction::Complete,expected_revision:Some(_),prompt:Some(goal),..}=>!goal.trim().is_empty(),
        Proposal::Dispatch{action,expected_direction:Some(direction),expected_revision:Some(_),prompt,..}=>{
            protocol::task_scope::verify_command(direction).is_some() && match action{
                DispatchAction::Task=>prompt.as_ref().is_some_and(|p|!p.trim().is_empty()),
                DispatchAction::Auto=>prompt.is_none()&&protocol::milestones::state(direction).active().is_some(),
                DispatchAction::Verify=>prompt.is_none(),
                _=>false
            }
        },
        _=>false
    }
}
#[allow(clippy::too_many_arguments)]
fn execute_foreground_proposal(delegate:&AppDelegate,root:&Path,session:&str,id:&str,proposal:Proposal,authority:Authority,observed_active_job:Option<&str>,admitted:&mut Option<String>)->String{
    let Authority::Foreground{paths:editable_paths,create_objective,bounded_outcome,resume}=authority else{return "No foreground capability.".into()};
    let Ok(decisions)=protocol::action_history::read_decisions(root)else{return "No action started: the authority journal is unreadable.".into();};
    let Ok(current_objectives)=protocol::action_history::read_objectives(root)else{return "No action started: the objective journal is unreadable.".into();};
    if decisions.iter().any(|d|d.proposal_id==id){return "No second action started: this exact request already has a receipt.".into();}
    let target=proposal.target();
    if let Some(candidate)=&resume{
        if !matches!(&proposal,Proposal::Dispatch{action:DispatchAction::Complete,..})||!target.as_ref().ok().is_some_and(|p|!target_busy(delegate,p)&&protocol::recovery::foreground_continuation(root,p).as_ref()==Some(candidate)){
            return "Not dispatched: the exact interrupted work changed. Existing edits remain preserved.".into();
        }
    }
    let continuation_of=resume.as_ref().map(|r|r.task_id.clone());
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:proposal.workspace().into(),session:session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:continuation_of.clone(),editable_paths:editable_paths.clone(),known_no_effect:false};
    let outcome=if let Ok(target)=target {
        let mut defer_direction=matches!(&proposal,Proposal::Direction{..})&&(target_busy(delegate,&target)||protocol::recovery::has_unresolved(&target));
        let _lease=if matches!(proposal,Proposal::Direction{..})&&!defer_direction&&!desk_runtime(delegate,&target,|r|r.agent.is_some()).unwrap_or(false){
            match protocol::lease::acquire(&target){Ok(lease)=>Some(lease),Err(_)=>{defer_direction=true;None}}
        }else{None};
        if defer_direction{
            if protocol::action_history::record_decision(root,&record(protocol::desk::QUEUED_DIRECTION.into())).is_ok(){*admitted=Some(proposal.workspace().to_owned());protocol::desk::QUEUED_DIRECTION.into()}
            else{"Direction not queued: the authority journal could not be saved.".into()}
        }else if target_busy(delegate,&target)||current_objectives.iter().any(|o|o.workspace==proposal.workspace()&&o.stage==protocol::action_history::ObjectiveStage::Queued){
            if let Proposal::Dispatch{action:DispatchAction::Complete,prompt:Some(goal),..}=&proposal{
                let Ok(objectives)=protocol::action_history::read_objectives(root)else{return "No follow-up queued: the authority journal is unreadable.".into();};
                let active=desk_runtime(delegate,&target,|r|r.auto.objective.as_ref().filter(|o|o.stage.active()).map(|o|o.id.clone())).flatten();
                // During an existing task its source revision legitimately
                // changes. Bind the queue to the exact job observed when
                // the human spoke, not the transient in-flight dirty hash.
                if active.as_deref().is_none()||active.as_deref()!=observed_active_job{return "No follow-up queued: the previously observed project job has changed.".into();}
                let predecessor=objectives.iter().rev().find(|o|o.workspace==proposal.workspace()&&o.stage==protocol::action_history::ObjectiveStage::Queued).map(|o|o.id.clone()).or(active);
                if let Some(predecessor)=predecessor.filter(|_|editable_paths.is_empty()||protocol::task_scope::validate_paths(&target,&editable_paths).is_ok()){
                    if let Some(basis)=protocol::action_history::DiscoveryBasis::capture(&target){
                        let queued=protocol::action_history::Objective{id:id.into(),workspace:proposal.workspace().into(),goal:goal.clone(),bounded_outcome,queued_after:Some(predecessor),editable_paths:editable_paths.clone(),basis,stage:protocol::action_history::ObjectiveStage::Queued,step:1,detail:"Queued after currently authorized work; no second writer started.".into(),previous_turn:None,previous_session:None,verified_milestone:None,seen_work:vec![],stop_requested:false};
                        if protocol::action_history::record_decision(root,&record("Foreground follow-up requested; queue not yet confirmed.".into())).is_ok()&&protocol::action_history::record_objective(root,&queued).is_ok(){
                            delegate.ivars().desk_control.borrow_mut().objective_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(1));
                            *admitted=Some(proposal.workspace().to_owned());
                            "Queued the requested follow-up after the current job. No second writer started.".into()
                        }else{"Could not save the follow-up; nothing new started.".into()}
                    }else{"Workspace identity unavailable; follow-up not queued.".into()}
                }else{"Workspace is busy outside a safely linked project job; follow-up not queued.".into()}
            }else{"Workspace is already busy; no second action was started.".into()}
        }
        else if let Some(predecessor_id)=observed_active_job{
            // It may have finished while the independent checks ran. Only
            // the exact completed predecessor's current final basis can
            // replace an in-flight revision, never an arbitrary recapture.
            let predecessor=protocol::action_history::read_objectives(root).ok().and_then(|items|items.into_iter().find(|o|o.id==predecessor_id&&o.workspace==proposal.workspace()&&o.stage==protocol::action_history::ObjectiveStage::Completed&&o.basis.current(&target)));
            if let (Some(predecessor),Proposal::Dispatch{workspace,action:DispatchAction::Complete,prompt,..})=(predecessor,&proposal){
                if protocol::recovery::has_unresolved(&target){"No follow-up started: the previous job has retained edits requiring exact continuation.".into()}
                else if protocol::action_history::record_decision(root,&record("Foreground follow-up requested after exact completed job; execution not yet confirmed.".into())).is_ok(){
                    let pinned=Proposal::Dispatch{workspace:workspace.clone(),action:DispatchAction::Complete,prompt:prompt.clone(),expected_direction:predecessor.basis.direction.authoritative,expected_revision:Some(predecessor.basis.revision)};
                    execute_with_admission(delegate,pinned,&target,id,Authority::Foreground{paths:editable_paths.clone(),create_objective,bounded_outcome,resume},admitted)
                }else{"Could not record follow-up; nothing new started.".into()}
            }else{"No follow-up started: the previous job did not finish at a confirmed current basis. Existing work remains preserved.".into()}
        }
        else if protocol::action_history::record_decision(root,&record("Foreground capability requested a scoped action; execution not yet confirmed.".into())).is_ok(){
            execute_with_admission(delegate,proposal.clone(),&target,id,Authority::Foreground{paths:editable_paths.clone(),create_objective,bounded_outcome,resume},admitted)
        }else{"Could not record request; no action was started.".into()}
    }else{"Not dispatched: workspace is unavailable.".into()};
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));
    outcome
}

pub(super) fn apply_foreground_action(delegate:&AppDelegate)->bool{
    let Some(root)=protocol::desk::root().and_then(|p|p.canonicalize().ok())else{return false;};
    let pending=desk_runtime(delegate,&root,|r|{
        let request=r.pending_desk_action.take()?;
        let session=r.active_session.clone()?;
        let agent=r.agent.clone()?;
        let valid=r.streaming_turn==Some(request.turn_id)&&!r.stop_requested&&r.proactive.is_none()&&r.foreground_invocation.as_deref()==Some(request.invocation_id.as_str())&&protocol::desk::host_deadline_ms()<request.deadline_ms;
        Some((session,agent,request,valid))
    }).flatten();
    let Some((session,agent,request,valid))=pending else{return false;};
    let id=request.id;
    let mut admitted=None;
    let result=if !valid||self_update::blocked(delegate){"No action started: foreground request no longer active or update in progress.".into()}
    else{match request.effect{
        ForegroundEffect::Advance{job_id}=>accept_advance(delegate,&root,&session,&id,&job_id,&mut admitted),
        ForegroundEffect::Task{job_id}=>accept_linked_task(delegate,&root,&session,&id,&job_id,&mut admitted),
        ForegroundEffect::Roadmap{job_id}=>accept_roadmap(delegate,&root,&session,&id,&job_id,&mut admitted),
        ForegroundEffect::Answer{job_id,answers}=>route_build_choice(delegate,&root,&session,&id,&job_id,&answers),
        ForegroundEffect::Stop{active_work:active}=>{
            let target=PathBuf::from(&active.workspace);
            if !protocol::desk::known_workspaces().contains(&target){
                "No Stop sent: the intended running workspace is not uniquely grounded.".into()
            }else if active.auto_id.is_none()&&active.turn.is_none(){
                // Dispatch was visible at submission but no exact worker turn
                // existed then. Never transfer that Stop to a later/replacement turn.
                "No Stop sent: the dispatch was awaiting its worker identity when you asked. I cannot safely stop an unidentified or replacement task; check current work and ask again if it is running.".into()
            }else{
                let same=desk_runtime(delegate,&target,|runtime|same_active_work(runtime,&active)).unwrap_or(false);
                if same {stop_workspace(delegate,&root,&target)}
                else{"No Stop sent: the originally observed work already ended or changed; no replacement task was cancelled.".into()}
            }
        },
        ForegroundEffect::ReviseDirection{workspace,draft,expected}=>{
            let target=PathBuf::from(&workspace);
            if !protocol::desk::known_workspaces().contains(&target)||protocol::direction::snapshot(&target).ok().as_ref()!=Some(&expected){
                "Direction not saved: the original project or Direction changed.".into()
            }else if let Some(proposal)=protocol::desk::revise_direction_from_snapshot(&target,expected,&draft){
                execute_foreground_proposal(delegate,&root,&session,&id,proposal,Authority::Foreground{paths:vec![],create_objective:None,bounded_outcome:false,resume:None},None,&mut admitted)
            }else{"Direction not saved: invalid, unchanged or protected sections could not be preserved.".into()}
        },
        ForegroundEffect::AppendMilestone{workspace,title,exit_criteria,expected}=>{
            let target=PathBuf::from(&workspace);
            if !protocol::desk::known_workspaces().contains(&target)||protocol::direction::snapshot(&target).ok().as_ref()!=Some(&expected)||protocol::recovery::has_unresolved(&target){
                "Milestone not saved: workspace or Direction changed or needs recovery.".into()
            }else if let Some(proposal)=protocol::desk::append_milestone_from_snapshot(&target,expected,&title,&exit_criteria){
                execute_foreground_proposal(delegate,&root,&session,&id,proposal,Authority::Foreground{paths:vec![],create_objective:None,bounded_outcome:false,resume:None},None,&mut admitted)
            }else{"Milestone not saved: invalid or duplicate milestone.".into()}
        },
        ForegroundEffect::Proposal{proposal,editable_paths,start_objective,bounded_outcome,continuation,observed_active_job}=>{
            if !foreground_proposal_allowed(&proposal)||start_objective.as_ref().is_some_and(|goal|goal.trim().is_empty()||!matches!(proposal.as_ref(),Proposal::CreateWorkspace{start_build:false,..}))||!editable_paths.is_empty()&&!matches!(proposal.as_ref(),Proposal::Dispatch{action:DispatchAction::Task|DispatchAction::Complete,..}){"No action performed: that effect is outside the foreground capability.".into()}
            else{execute_foreground_proposal(delegate,&root,&session,&id,*proposal,Authority::Foreground{paths:editable_paths,create_objective:start_objective,bounded_outcome,resume:continuation.map(|c|*c)},observed_active_job.as_deref(),&mut admitted)}
        },
    }};
    let event=Event::DeskDecision{proposal_id:id.clone(),outcome:result.clone(),admitted_workspace:admitted};
    let persisted=session::append_desk_event(&root,&session,&event).is_ok();
    // Local truth must remain visible even if the chat log is temporarily
    // unwritable. The worker separately received the exact outcome.
    desk_runtime(delegate,&root,|r|if r.active_session.as_deref()==Some(&session){r.transcript.apply(&event);});
    let response=if persisted{result}else{format!("{result}; the conversation receipt could not be saved.")};
    agent.respond_desk_action(&id,response);
    true
}

pub(super) fn tick(delegate: &AppDelegate, focused: bool) -> bool {
    let Some(root) = protocol::desk::root().and_then(|p| p.canonicalize().ok()) else {
        return false;
    };
    let restored=resume_objectives(delegate,&root);
    let outcome_changed=deliver_job_outcomes(delegate,&root)||restored;
    let queued_changed = apply_queued_directions(delegate, &root);
    let ivars = delegate.ivars();
    // Complete a scheduled review even if the user has switched to another workspace.
    let completed = desk_runtime(delegate, &root, |r| {
        if r.streaming_turn.is_some() || r.dispatch_pending {
            return None;
        }
        let run = r.proactive.take()?;
        let proposals = r
            .transcript
            .rows()
            .iter()
            .skip(run.rows)
            .filter_map(|row| match row {
                transcript::Row::DeskProposal {
                    proposal_id,
                    proposal,
                    outcome: None,
                    ..
                } => Some((proposal_id.clone(), proposal.clone())),
                _ => None,
            })
            .collect();
        Some((run, proposals))
    })
    .flatten();
    let mut dirty = queued_changed || outcome_changed;
    if let Some((run, proposals)) = completed {
        let rows = run.rows;
        let failed = run.failed;
        finish_review(delegate, &root, run, proposals);
        let decision = desk_runtime(delegate, &root, |r| {
            r.transcript
                .rows()
                .iter()
                .skip(rows)
                .any(|row| matches!(row, transcript::Row::DeskProposal { outcome: None, .. }))
        })
        .unwrap_or(false);
        let background = ivars.state.borrow().workspace.as_deref() != Some(root.as_path());
        if (failed || decision) && (background || !focused) {
            notifications::notify(
                delegate.mtm(),
                &root,
                if failed { "Review failed" } else { "Decision" },
            );
        }
        dirty = true;
    }
    let evidence = ivars.evidence.borrow().latest.clone();
    if evidence.is_empty() {
        return dirty;
    }
    let mut control = ivars.desk_control.borrow_mut();
    control.load(&root);
    if !control
        .policy
        .due(&control.review, &evidence, protocol::evidence::now())
    {
        return dirty;
    }
    let desk_focused = focused && {
        let active = ivars.state.borrow();
        active.workspace.as_deref() == Some(root.as_path()) && active.desk_draft
    };
    if desk_focused {
        return dirty;
    }
    ensure_desk(delegate, &root);
    let available = desk_runtime(delegate, &root, |r| {
        !busy(r) && r.active_session.is_some() && r.agent.is_some()
    })
    .unwrap_or(false);
    if !available {
        return dirty;
    }
    let prompt = desk_chat_prompt(
        delegate,
        "Desk review · check for meaningful project changes. Compare observed outcomes and current objectives; quietly conclude if no action is useful. Only propose significant next steps. Do not dispatch or write directly.",
    );
    control.review.observed_through = evidence
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(control.review.observed_through);
    control.review.last_review_at = protocol::evidence::now();
    if desk_policy::save(&root, "review.json", &control.review).is_err() {
        return dirty;
    }
    drop(control);
    let queued = desk_runtime(delegate, &root, |r| {
        let Some(session_id) = r.active_session.clone() else {
            return false;
        };
        if r.agent
            .as_ref()
            .is_some_and(|h| h.start_turn_with_images(&prompt, vec![]))
        {
            r.dispatch_pending = true;
            r.proactive = Some(ProactiveRun {
                rows: r.transcript.rows().len(),
                session: session_id,
                evidence,
                failed: false,
            });
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    dirty || queued
}

#[test]
fn terminal_linked_receipt_cannot_be_reopened_by_a_stale_stop() {
    let target=Path::new("/fixture/AlphaKit");
    let mut run=protocol::action_history::Run{proposal_id:"dispatch".into(),workspace:target.display().to_string(),session:"worker".into(),turn:1,action:DispatchAction::Task,phase:protocol::action_history::RunPhase::Started,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    assert!(stoppable_linked_run(vec![run.clone()],target,"worker",1).is_some());
    let started=run.clone();run.phase=protocol::action_history::RunPhase::Finished;run.at=2;
    assert!(stoppable_linked_run(vec![started,run],target,"worker",1).is_none());
}

#[test]
fn actual_outcome_separates_discovery_verified_commit_and_blocked_commit(){
    let mut run=protocol::action_history::Run{proposal_id:"p".into(),workspace:"/fixture/Journal".into(),session:"worker".into(),turn:1,action:DispatchAction::Build,phase:protocol::action_history::RunPhase::Finished,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    let proposal=Event::Proposal{turn_id:1,title:"Choose desktop form".into(),description:"Decide a GUI or CLI.".into()};
    let text=job_message(&run,&[proposal],0);
    assert!(text.contains("waiting for a decision")&&text.contains("no implementation"));
    let forks=vec![
        protocol::planning::Choice{question:"Stack?".into(),evidence:None,options:vec![protocol::planning::OptionItem{label:"Option A".into(),detail:"GUI".into(),recommended:true},protocol::planning::OptionItem{label:"Option B".into(),detail:"CLI".into(),recommended:false}],rule:None},
        protocol::planning::Choice{question:"Storage?".into(),evidence:None,options:vec![protocol::planning::OptionItem{label:"Option A".into(),detail:"Files".into(),recommended:true},protocol::planning::OptionItem{label:"Option B".into(),detail:"SQLite".into(),recommended:false}],rule:None},
    ];
    let choices=[protocol::desk::ChoiceAnswer{question:2,option:2},protocol::desk::ChoiceAnswer{question:1,option:1}];
    assert_eq!(resolve_choices(&forks,&choices),Some(vec![("Stack?".into(),"Option A — GUI".into()),("Storage?".into(),"Option B — SQLite".into())]));
    assert!(resolve_choices(&forks,&choices[..1]).is_none());

    let duplicate=[protocol::desk::ChoiceAnswer{question:1,option:1},protocol::desk::ChoiceAnswer{question:1,option:2}];
    assert!(resolve_choices(&forks,&duplicate).is_none());
    let invalid=[protocol::desk::ChoiceAnswer{question:1,option:0},protocol::desk::ChoiceAnswer{question:2,option:2}];
    assert!(resolve_choices(&forks,&invalid).is_none());
    run.action=DispatchAction::Auto;
    run.check=Some(protocol::action_history::Check{command:Some("cargo test".into()),passed:Some(true),revision:None,committed_revision:None});
    run.workflow_end=Some("Commit skipped".into());
    let text=job_message(&run,&[Event::CommitResult{hash:None,subject:None,error:Some("unattributed source".into())}],0);
    assert!(text.contains("Verification passed. Commit blocked: unattributed source"));
    assert!(!text.contains("changes were committed"));
    run.phase=protocol::action_history::RunPhase::Cancelled;run.check=None;
    assert!(job_message(&run,&[],0).contains("Cancelled; existing edits are preserved"));

}


#[test]
fn pinned_stop_cannot_cancel_replacement_worker(){
    let mut runtime=WorkspaceRuntime{active_session:Some("worker".into()),streaming_turn:Some(7),..Default::default()};
    let mut pin=protocol::desk::ActiveWork{workspace:"/Fixture".into(),session:Some("worker".into()),turn:Some(7),auto_id:None};
    assert!(same_active_work(&runtime,&pin));
    runtime.streaming_turn=Some(8);
    assert!(!same_active_work(&runtime,&pin));
    // A queued dispatch was observed before an exact worker turn existed.
    pin.turn=None;runtime.dispatch_pending=true;
    assert!(!same_active_work(&runtime,&pin));
    runtime.streaming_turn=None;
    assert!(!same_active_work(&runtime,&pin));
    pin.auto_id=Some("original-auto".into());runtime.auto.active=true;runtime.auto.desk_id=Some("original-auto".into());
    assert!(same_active_work(&runtime,&pin)); // same workflow, next internal turn
    runtime.auto.desk_id=Some("replacement-auto".into());
    assert!(!same_active_work(&runtime,&pin));
}

#[test]
fn roadmap_save_preserves_prior_verify(){
    let doc="## Goal\nOriginal\n## Verify Command\nold-check\n";
    let section="## Milestones\n### Milestone 1 (CURRENT): Prototype\nExit criteria: works\n";
    let saved=protocol::milestones::initialize(doc,section).unwrap();
    assert!(saved.starts_with(doc));assert_eq!(protocol::task_scope::verify_command(&saved).as_deref(),Some("old-check"));
}

#[test]
fn exact_legacy_proposal_can_be_imported_without_title_magic(){
    use protocol::action_history::{Run,RunPhase,DiscoveryBasis};
    let old="# Goal\nLocal-first journal.\n\n## Milestone 1 — Working journal\nKeep all entries locally.\n\n## Verify Command\n`cargo test`\n";
    let basis=DiscoveryBasis{revision:protocol::revision::Revision{head:"initial".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},direction:protocol::direction::Snapshot{authoritative:Some(old.into()),legacy:None}};
    let mut run=Run{proposal_id:"old-job".into(),workspace:"/fixture/Journal".into(),session:"old-session".into(),turn:4,action:DispatchAction::Build,phase:RunPhase::Finished,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:Some(basis),discovery_mode:None};
    let historical=Event::Proposal{turn_id:4,title:"Milestone roadmap, different name".into(),description:"Some explanatory prose\n\n## Milestones\n### Milestone 1 (CURRENT): Core\nExit criteria: Check passes\n### Milestone 2 (UPCOMING): Polish\nExit criteria: Usable\n".into()};
    let section=linked_plan(&run,std::slice::from_ref(&historical)).unwrap().section().unwrap();
    let saved=protocol::milestones::initialize(old,&section).unwrap();
    assert!(saved.starts_with(old));
    assert_eq!(protocol::task_scope::verify_command(&saved).as_deref(),Some("cargo test"));
    assert!(linked_plan(&run,&[historical.clone(),historical.clone()]).is_none());
    run.discovery_mode=Some(protocol::planning::Mode::Roadmap);
    assert!(linked_plan(&run,&[historical]).is_none());
}

#[test]
fn interrupted_verified_transition_reconciles_only_exact_persisted_direction(){
    use protocol::action_history::{Decision,Run,RunPhase,Check};
    let root=std::env::temp_dir().join(format!("advance-reconcile-{}-{}",std::process::id(),protocol::evidence::timestamp()));std::fs::create_dir_all(&root).unwrap();
    let old="## Verify Command\ntrue\n## Milestones\n### Milestone 1 (CURRENT): Core\nExit criteria: works\n";
    let advanced=protocol::milestones::advance(old).unwrap();
    let d=Decision{proposal_id:"verify".into(),workspace:root.to_string_lossy().into_owned(),session:"desk".into(),proposal:Proposal::Direction{workspace:root.to_string_lossy().into_owned(),content:advanced.clone(),summary:"Advance".into(),expected:Some(old.into()),expected_legacy:None},outcome:"Dispatched Verify".into(),at:1,notify:true,continuation_of:Some("discovery".into()),editable_paths:vec![],known_no_effect:false};
    let mut run=Run{proposal_id:"verify".into(),workspace:d.workspace.clone(),session:"worker".into(),turn:2,action:DispatchAction::Verify,phase:RunPhase::Started,at:1,check:Some(Check{command:Some("true".into()),passed:Some(true),revision:Some(protocol::revision::Revision{head:"old".into(),fingerprint:"old".into(),branch:None,content_fingerprint:None}),committed_revision:None}),commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    run.discovery_basis=Some(protocol::action_history::DiscoveryBasis{revision:run.check.as_ref().unwrap().revision.clone().unwrap(),direction:protocol::direction::Snapshot{authoritative:Some(old.into()),legacy:None}});
    let p=root.join("PROJECT_DIRECTION.md");std::fs::write(&p,old).unwrap();assert!(!observed_advanced_after_interruption(&d,&run,&root));
    std::fs::write(&p,&advanced).unwrap();assert!(observed_advanced_after_interruption(&d,&run,&root));
    run.check.as_mut().unwrap().passed=Some(false);assert!(!observed_advanced_after_interruption(&d,&run,&root));run.check.as_mut().unwrap().passed=Some(true);
    std::fs::write(&p,format!("{advanced}\nUnrelated edit")).unwrap();assert!(!observed_advanced_after_interruption(&d,&run,&root));
    std::fs::remove_dir_all(root).unwrap();
}

fn objective_decision_detail(run:&protocol::action_history::Run,events:&[Event])->Option<String>{
    match linked_plan(run,events)?{
        LinkedPlan::Typed(protocol::planning::Result::Verification{command,purpose,requires_trusted:true,..})=>Some(format!("Purpose: {}. Exact command: `{command}`. It would have normal-account access, including possible external resources. Choose Allow this check if you want to grant that access.",short_text(&purpose,240))),
        LinkedPlan::Typed(protocol::planning::Result::Advance{evidence})=>Some(format!("Milestone ready for transition review: {}.",short_text(&evidence,300))),
        LinkedPlan::Typed(protocol::planning::Result::Choice{questions})=>Some(format!("{} You can answer naturally with your choices.",questions.iter().map(|q|format!("{} Options: {}.",q.question,q.options.iter().map(|o|format!("{} — {}",o.label,short_text(&o.detail,160))).collect::<Vec<_>>().join(" / "))).collect::<Vec<_>>().join(" "))),
        _=>None
    }
}
fn read_objectives_for_resume(c:&mut Control,root:&Path,now:std::time::Instant)->Option<Vec<protocol::action_history::Objective>>{
    if c.objectives_initialized&&!c.objective_retry.is_some_and(|t|t<=now){return None;}
    c.objectives_initialized=true;
    c.objective_retry=None;
    match protocol::action_history::read_objectives(root){
        Ok(objectives)=>{c.objective_read_failures=0;Some(objectives)},
        Err(_)=>{
            // A partial append or transient filesystem error conveys no
            // authority. Retry the strict read, not any individual action.
            // Cap attempts so a damaged journal doesn't spin indefinitely.
            const RETRY_SECS:[u64;3]=[1,2,4];
            c.objective_retry=RETRY_SECS.get(c.objective_read_failures).map(|secs|now+std::time::Duration::from_secs(*secs));
            c.objective_read_failures=c.objective_read_failures.saturating_add(1);
            None
        }
    }
}

#[test]
fn objective_recovery_retries_a_partial_journal_but_never_resumes_from_it(){
    use protocol::action_history::{DiscoveryBasis,Objective,ObjectiveStage};
    use std::time::{Duration,Instant};
    let root=std::env::temp_dir().join(format!("desk-journal-retry-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    let basis=DiscoveryBasis{revision:protocol::revision::Revision{head:"initial".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},direction:protocol::direction::Snapshot{authoritative:None,legacy:None}};
    let objective=Objective{id:"queued-exact".into(),workspace:"/fixture".into(),goal:"work".into(),bounded_outcome:true,queued_after:Some("preceding".into()),editable_paths:vec![],basis,stage:ObjectiveStage::Queued,step:1,detail:"Queued.".into(),previous_turn:None,previous_session:None,verified_milestone:None,seen_work:vec![],stop_requested:false};
    protocol::action_history::record_objective(&root,&objective).unwrap();
    let journal=root.join("objectives.ndjson");
    let original=std::fs::read(&journal).unwrap();
    let mut partial=original.clone();partial.extend_from_slice(b"{\"id\":");
    std::fs::write(&journal,&partial).unwrap();
    let now=Instant::now();
    let mut restored=Control::default();
    let initial=read_objectives_for_resume(&mut restored,&root,now);
    let scheduled=restored.objective_retry;
    let not_due=read_objectives_for_resume(&mut restored,&root,now);
    std::fs::write(&journal,&original).unwrap();
    let recovered=read_objectives_for_resume(&mut restored,&root,now+Duration::from_secs(1));
    let inactive_after_success=read_objectives_for_resume(&mut restored,&root,now+Duration::from_secs(2));
    let mut broken=Control::default();
    std::fs::write(&journal,&partial).unwrap();
    for (secs,next) in [(0,Some(1)),(1,Some(3)),(3,Some(7)),(7,None)]{
        assert!(read_objectives_for_resume(&mut broken,&root,now+Duration::from_secs(secs)).is_none());
        assert_eq!(broken.objective_retry,next.map(|delta|now+Duration::from_secs(delta)));
    }
    let never_again=broken.objective_retry;
    assert_eq!(std::fs::read(&journal).unwrap(),partial);
    std::fs::remove_dir_all(root).unwrap();
    assert!(initial.is_none()&&not_due.is_none()&&inactive_after_success.is_none());
    assert_eq!(scheduled,Some(now+Duration::from_secs(1)));
    assert_eq!(recovered.unwrap()[0].id,objective.id);
    assert_eq!(never_again,None);
}

fn resume_objectives(delegate:&AppDelegate,root:&Path)->bool{
    use protocol::action_history::{ObjectiveStage,RunPhase};
    let Some(objectives)=read_objectives_for_resume(&mut delegate.ivars().desk_control.borrow_mut(),root,std::time::Instant::now())else{return false;};
    let mut changed=false;
    let mut counts=std::collections::HashMap::new();
    for o in objectives.iter().filter(|o|o.stage.active()){*counts.entry(o.workspace.clone()).or_insert(0usize)+=1;}
    for mut o in objectives.iter().filter(|o|o.stage.active()).cloned(){
        if counts.get(&o.workspace).copied().unwrap_or_default()!=1 {o.stage=ObjectiveStage::Paused;o.detail="Conflicting durable objectives for the same workspace; review before resuming.".into();if protocol::action_history::record_objective(root,&o).is_ok(){delegate.ivars().desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now());changed=true;}continue;}
        let workspace=PathBuf::from(&o.workspace);
        if target_busy(delegate,&workspace){
            if !desk_runtime(delegate,&workspace,|r|r.auto.objective.as_ref().is_some_and(|active|active.id==o.id)).unwrap_or(false){delegate.ivars().desk_control.borrow_mut().objective_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));}
            continue;
        }
        // A live worker owned by another process may still be writing its terminal result.
        let own_worker=desk_runtime(delegate,&workspace,|r|r.agent.is_some()).unwrap_or(false);
        let lease=if own_worker{None}else{match protocol::lease::acquire(&workspace){Ok(lease)=>Some(lease),Err(_)=>{delegate.ivars().desk_control.borrow_mut().objective_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));continue;}}};
        let mut run=workflow::latest_objective_run(&o);
        if lease.is_some(){
            if let Some(r)=run.take(){
                let recovered=if r.phase.terminal(){r}else{
                    let events=session::strict_session_events(&workspace,&r.session).unwrap_or_default();
                    let recovered=protocol::action_history::reconcile_dead_run(r,&events);
                    if protocol::action_history::record_run(root,&recovered).is_err(){continue;}
                    recovered
                };
                run=Some(recovered);
            }
        }
        drop(lease);
        if o.stop_requested {
            let (stage,detail)=workflow::stop_disposition(&o,run.as_ref(),protocol::revision::capture(&workspace).as_ref());
            o.stage=stage;o.detail=detail.into();
            if stage==ObjectiveStage::Completed{if let Some(basis)=protocol::action_history::DiscoveryBasis::capture(&workspace){o.basis=basis;}}
            if protocol::action_history::record_objective(root,&o).is_ok(){delegate.ivars().desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now());changed=true;}
            continue;
        }
        let can_resume=run.as_ref().is_some_and(|r|r.phase==RunPhase::Finished&&session::latest_session(&workspace).as_deref()==Some(r.session.as_str()))
            &&protocol::desk::known_workspaces().contains(&workspace);
        if can_resume&&restore_discovery_runtime(delegate,run.as_ref().unwrap()){
            desk_runtime(delegate,&workspace,|runtime|{
                runtime.auto=AutoState{active:true,foreground:true,desk_id:Some(o.id.clone()),objective:Some(o.clone()),phase:"Resuming project objective".into(),..Default::default()};
                workflow::advance_objective(runtime);
                if !runtime.auto.active{runtime.outcome_ready=true;finish_auto_outcome(runtime,None);}
            });changed=true;
        }else{
            o.stage=ObjectiveStage::Paused;o.detail="Interrupted before a confirmed safe continuation. Existing edits are preserved; inspect recovery before retrying.".into();
            if protocol::action_history::record_objective(root,&o).is_ok(){delegate.ivars().desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now());changed=true;}
        }
    }
    // The same durable objective journal stores follow-ups. Only a confirmed
    // completed predecessor at its exact final basis can authorize a new run.
    for mut o in objectives.iter().filter(|o|o.stage==ObjectiveStage::Queued).cloned(){
        let workspace=PathBuf::from(&o.workspace);
        let predecessor=o.queued_after.as_ref().and_then(|id|objectives.iter().find(|p|&p.id==id&&p.workspace==o.workspace));
        if target_busy(delegate,&workspace)||predecessor.is_some_and(|p|p.stage.active()||p.stage==ObjectiveStage::Queued){
            delegate.ivars().desk_control.borrow_mut().objective_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(1));continue;
        }
        let decision=protocol::action_history::read_decisions(root).ok().into_iter().flatten().rev().find(|d|d.proposal_id==o.id&&d.workspace==o.workspace&&d.notify&&d.editable_paths==o.editable_paths&&matches!(&d.proposal,Proposal::Dispatch{action:DispatchAction::Complete,prompt:Some(goal),..}if goal==&o.goal));
        let ready=predecessor.is_some_and(|p|p.stage==ObjectiveStage::Completed&&p.basis.current(&workspace))
            &&protocol::desk::known_workspaces().contains(&workspace)&&!protocol::recovery::has_unresolved(&workspace);
        if let (Some(mut decision),Some(predecessor))=(decision.filter(|_|ready),predecessor){
            let basis=predecessor.basis.clone();
            let proposal=Proposal::Dispatch{workspace:o.workspace.clone(),action:DispatchAction::Complete,prompt:Some(o.goal.clone()),expected_direction:basis.direction.authoritative,expected_revision:Some(basis.revision)};
            let outcome=execute(delegate,proposal,&workspace,&o.id,Authority::Foreground{paths:o.editable_paths.clone(),create_objective:None,bounded_outcome:o.bounded_outcome,resume:None});
            decision.outcome=outcome.clone();decision.at=protocol::evidence::now();let _=protocol::action_history::record_decision(root,&decision);
            if outcome.starts_with("Dispatched "){changed=true;continue;}
            o.detail=format!("Queued follow-up could not start: {outcome}");
        }else{o.detail="Queued follow-up paused because the prior job did not finish at a confirmed current revision, or workspace ownership changed.".into();}
        o.stage=ObjectiveStage::Paused;
        if protocol::action_history::record_objective(root,&o).is_ok(){delegate.ivars().desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now());changed=true;}
    }
    changed
}

#[test]
fn linked_task_retry_requires_no_durable_objective_or_worker_run(){
    let root=std::env::temp_dir().join(format!("desk-link-retry-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    std::fs::create_dir_all(&root).unwrap();
    assert!(linked_task_never_started(&root,"candidate"));
    let run=protocol::action_history::Run{proposal_id:"candidate".into(),workspace:"/fixture".into(),session:"worker".into(),turn:1,action:DispatchAction::Complete,phase:protocol::action_history::RunPhase::Requested,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    protocol::action_history::record_run(&root,&run).unwrap();
    assert!(!linked_task_never_started(&root,"candidate"));
    assert!(linked_task_never_started(&root,"unstarted"));
    let basis=protocol::action_history::DiscoveryBasis{revision:protocol::revision::Revision{head:"initial".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},direction:protocol::direction::Snapshot{authoritative:None,legacy:None}};
    let objective=protocol::action_history::Objective{id:"reserved".into(),workspace:"/fixture".into(),goal:"work".into(),bounded_outcome:true,queued_after:None,editable_paths:vec![],basis,stage:protocol::action_history::ObjectiveStage::Paused,step:1,detail:"Uncertain dispatch".into(),previous_turn:None,previous_session:None,verified_milestone:None,seen_work:vec![],stop_requested:false};
    protocol::action_history::record_objective(&root,&objective).unwrap();
    assert!(!linked_task_never_started(&root,"reserved"));
    std::fs::write(root.join("runs.ndjson"),"malformed\n").unwrap();
    assert!(!linked_task_never_started(&root,"unstarted"));
    std::fs::remove_dir_all(root).unwrap();
}


#[test]
fn deleted_terminal_thread_does_not_request_outcome_retry_but_corrupt_or_uncertain_does(){
    use protocol::action_history::{Run,RunPhase};
    let root=std::env::temp_dir().join(format!("desk-missing-origin-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    let sessions=protocol::desk::sessions(&root);
    std::fs::create_dir_all(&sessions).unwrap();
    let mut run=Run{proposal_id:"job".into(),workspace:"/fixture".into(),session:"worker".into(),turn:1,action:DispatchAction::Task,phase:RunPhase::Finished,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    assert!(terminal_origin_missing(&root,"deleted",false,None,Some(&run),true));
    assert!(!terminal_origin_missing(&root,"deleted",true,None,Some(&run),true));
    assert!(!terminal_origin_missing(&root,"deleted",false,None,None,true));
    assert!(terminal_origin_missing(&root,"deleted",false,None,None,false));
    run.phase=RunPhase::Started;
    assert!(!terminal_origin_missing(&root,"deleted",false,None,Some(&run),true));
    run.phase=RunPhase::Finished;
    let existing=sessions.join("broken");
    std::fs::create_dir(&existing).unwrap();
    assert!(!terminal_origin_missing(&root,"broken",false,None,Some(&run),true)); // missing event log
    std::fs::write(existing.join("events.ndjson"),"malformed").unwrap();
    assert!(!terminal_origin_missing(&root,"broken",false,None,Some(&run),true));
    assert!(!terminal_origin_missing(&root,"../deleted",false,None,Some(&run),true));
    std::fs::remove_dir_all(&sessions).unwrap();
    assert!(!terminal_origin_missing(&root,"deleted",false,None,Some(&run),true)); // uncertain parent
    std::fs::remove_dir_all(root).unwrap();
}

/// Resolve only an exact native transcript receipt from the visible Desk
/// thread, not a model-supplied absolute path. Finder reveal cannot execute
/// the file. Re-check registration and regular canonical existence on click.
pub(super) fn recorded_file_for_reveal(root:&Path,session_id:&str,job_id:&str,relative:&str,registered:&[PathBuf])->Option<PathBuf>{
    if !protocol::evidence::public_path(relative){return None;}
    let events=session::strict_session_events(root,session_id)?;
    let mut receipts=events.iter().filter_map(|event|match event{
        Event::DeskJobOutcome{proposal_id,artifacts:Some(artifacts),..}if proposal_id==job_id=>Some(artifacts),_=>None
    });
    let artifacts=receipts.next()?;
    if receipts.next().is_some(){return None;}
    let workspace=Path::new(&artifacts.workspace);
    if !registered.iter().any(|path|path==workspace)||!artifacts.present_files(workspace).iter().any(|file|file==relative){return None;}
    Some(workspace.join(relative))
}

#[test]
fn recorded_file_reveal_rechecks_exact_session_receipt_registered_regular_path(){
    let base=std::env::temp_dir().join(format!("desk-reveal-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    std::fs::create_dir_all(&base).unwrap();
    let base=base.canonicalize().unwrap();
    let root=base.join("desk");let workspace=base.join("project");
    std::fs::create_dir_all(root.join("sessions/thread")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("index.html"),"toy").unwrap();
    std::fs::write(workspace.join("other.html"),"not recorded").unwrap();
    let artifact=protocol::evidence::RecordedArtifacts{workspace:workspace.to_string_lossy().into_owned(),verified_revision:protocol::revision::Revision{head:"head".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},changed_files:vec!["index.html".into()],public_changed_file_count:1};
    let event=Event::DeskJobOutcome{proposal_id:"job".into(),message:"Done".into(),model_receipt:"Verified".into(),artifacts:Some(artifact),saved_check_error:None};
    // The same canonical session helper is used by the actual native click.
    let sessions=protocol::desk::sessions(&root);
    std::fs::create_dir_all(sessions.join("thread")).unwrap();
    std::fs::write(sessions.join("thread/events.ndjson"),event.to_line().unwrap()+"\n").unwrap();
    let registered=vec![workspace.clone()];
    assert_eq!(recorded_file_for_reveal(&root,"thread","job","index.html",&registered),Some(workspace.join("index.html")));
    assert!(recorded_file_for_reveal(&root,"thread","wrong","index.html",&registered).is_none());
    assert!(recorded_file_for_reveal(&root,"thread","job","other.html",&registered).is_none());
    assert!(recorded_file_for_reveal(&root,"thread","job","../project/index.html",&registered).is_none());
    assert!(recorded_file_for_reveal(&root,"thread","job","index.html",&[]).is_none());
    std::fs::remove_file(workspace.join("index.html")).unwrap();
    assert!(recorded_file_for_reveal(&root,"thread","job","index.html",&registered).is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("other.html",workspace.join("index.html")).unwrap();
        assert!(recorded_file_for_reveal(&root,"thread","job","index.html",&registered).is_none());
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn unsuccessful_temporary_command_does_not_assert_behavior_false(){
    use protocol::action_history::{Run,RunPhase,Check};
    let revision=protocol::revision::Revision{head:"initial".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None};
    let mut run=Run{proposal_id:"job".into(),workspace:"/fixture".into(),session:"worker".into(),turn:2,action:DispatchAction::Verify,phase:RunPhase::Finished,at:1,check:Some(Check{command:Some("check".into()),passed:Some(false),revision:Some(revision),committed_revision:None}),commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:Some(protocol::planning::Mode::Verification)};
    let events=[
        Event::ToolCall{turn_id:2,call_id:"actual".into(),name:"verify".into(),input:"check".into()},
        Event::ToolResult{turn_id:2,call_id:"actual".into(),name:"verify".into(),output:"command failed: invalid invocation".into()},
        Event::ToolResult{turn_id:2,call_id:"other".into(),name:"verify".into(),output:"unrelated result".into()},
        Event::AssistantDelta{turn_id:2,text:"unsupported assertion claim".into()},
    ];
    let detail=temporary_check_detail(&run,&events,true);
    assert!(detail.contains("requested behavior was not established")&&detail.contains("invalid invocation"));
    assert!(!detail.contains("unsupported assertion")&&!detail.contains("unrelated result"));
    assert!(job_message(&run,&events,0).contains(&detail));
    let historical=temporary_check_detail(&run,&events,false);
    assert!(historical.contains("requested behavior was not established"));
    assert!(!historical.contains("invalid invocation"));
    run.check.as_mut().unwrap().passed=Some(true);
    assert!(temporary_check_detail(&run,&events,true).contains("passed at the tested revision"));
    assert!(!temporary_check_detail(&run,&events,true).contains("invalid invocation"));
    run.phase=RunPhase::Cancelled;
    assert!(temporary_check_detail(&run,&events,false).contains("No completed passing result was confirmed"));
    assert!(!temporary_check_detail(&run,&events,false).contains("passed at the tested revision"));
    run.phase=RunPhase::Finished;
    run.check=None;
    assert!(temporary_check_detail(&run,&events,true).contains("did not execute"));
}

#[test]
fn temporary_equal_command_does_not_authorize_saved_milestone_transition(){
    use protocol::{action_history::DiscoveryBasis,evidence};
    let root=std::env::temp_dir().join(format!("temp-verify-gate-{}-{}",std::process::id(),evidence::timestamp()));
    std::fs::create_dir_all(root.join(".pi/sessions/worker")).unwrap();
    assert!(std::process::Command::new("git").args(["init","-q"]).current_dir(&root).status().unwrap().success());
    let direction="## Verify Command\ntrue\n## Milestones\n### Milestone 1 (CURRENT): Core\nExit criteria: works\n";
    std::fs::write(root.join("PROJECT_DIRECTION.md"),direction).unwrap();
    std::fs::write(root.join(".git/info/exclude"),"/.pi/\n").unwrap();
    let basis=DiscoveryBasis::capture(&root).unwrap();
    let event=|turn_id,command:&str,passed,temporary|Event::VerificationObserved{turn_id,command:command.into(),passed,revision:Some(basis.revision.clone()),observed_at:Some(evidence::timestamp()),temporary};
    let completed=|turn_id|Event::TurnCompleted{turn_id};
    let write=|events:&[Event]|std::fs::write(root.join(".pi/sessions/worker/events.ndjson"),events.iter().map(|e|e.to_line().unwrap()+"\n").collect::<String>()).unwrap();
    write(&[event(1,"true",true,true),completed(1)]);
    let snapshot=evidence::snapshot(&root);
    assert_eq!(snapshot.temporary_verification_current,Some(true));
    assert_eq!(snapshot.verification_current,None);
    assert!(!verified_transition(&root,&basis));assert!(save_advance(&root,&basis).is_err());
    assert_eq!(std::fs::read_to_string(root.join("PROJECT_DIRECTION.md")).unwrap(),direction);
    write(&[event(1,"true",true,false),completed(1),event(2,"false",false,true),completed(2)]);
    let snapshot=evidence::snapshot(&root);
    assert_eq!(snapshot.verification_current,Some(true));
    assert_eq!(snapshot.temporary_verification_current,Some(false));
    assert_eq!(snapshot.temporary_verification.unwrap().passed,Some(false));
    assert!(verified_transition(&root,&basis));
    // Another separate session can observe a check without shadowing the gate.
    std::fs::create_dir_all(root.join(".pi/sessions/another")).unwrap();
    std::fs::write(root.join(".pi/sessions/another/events.ndjson"),[event(3,"true",true,true),completed(3)].iter().map(|e|e.to_line().unwrap()+"\n").collect::<String>()).unwrap();
    let snapshot=evidence::snapshot(&root);
    assert_eq!(snapshot.verification_current,Some(true));
    assert_eq!(snapshot.temporary_verification_current,Some(true));
    assert!(verified_transition(&root,&basis));
    // A newer actual ordinary failure invalidates the saved gate, even with a
    // successful temporary check available.
    write(&[event(4,"true",false,false),completed(4)]);
    let snapshot=evidence::snapshot(&root);
    assert_eq!(snapshot.verification_current,Some(false));
    assert_eq!(snapshot.temporary_verification_current,Some(true));
    assert!(!verified_transition(&root,&basis));
    std::fs::remove_dir_all(root).unwrap();
}


#[test]
fn diagnostic_followup_preserves_native_first_failure_and_hides_model_rationale_in_history(){
    use protocol::action_history::{Run,RunPhase,Check};
    let revision=protocol::revision::Revision{head:"exact".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None};
    let mut run=Run{proposal_id:"job".into(),workspace:"/fixture".into(),session:"worker".into(),turn:9,action:DispatchAction::Verify,phase:RunPhase::Finished,at:1,check:Some(Check{command:Some("second".into()),passed:Some(true),revision:Some(revision.clone()),committed_revision:None}),commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:Some(protocol::planning::Mode::Verification)};
    let first_command="PRIVATE_FIRST_COMMAND".repeat(2200);let second_command="PRIVATE_SECOND_COMMAND".repeat(2200);
    let events=[
        Event::VerificationObserved{turn_id:9,command:first_command.clone(),passed:false,revision:Some(revision.clone()),observed_at:Some(1),temporary:true},
        Event::TemporaryCheckDiagnosis{turn_id:9,first_command,reason:"LOCAL_ONLY_RATIONALE".into(),followup_command:Some(second_command.clone())},
        Event::VerificationObserved{turn_id:9,command:second_command,passed:true,revision:Some(revision),observed_at:Some(2),temporary:true},
    ];
    let detail=temporary_check_detail(&run,&events,true);
    assert!(detail.contains("Initial temporary check")&&detail.contains("failed to pass")&&detail.contains("Separate follow-up")&&detail.contains("passed at the tested revision")&&detail.contains("LOCAL_ONLY_RATIONALE"));
    assert!(detail.len()<2000&&!detail.contains("PRIVATE_FIRST_COMMAND")&&!detail.contains("PRIVATE_SECOND_COMMAND"));
    let historical=temporary_check_detail(&run,&events,false);
    assert!(historical.contains("failed to pass")&&historical.contains("Separate follow-up")&&historical.contains("passed at the tested revision")&&!historical.contains("LOCAL_ONLY_RATIONALE"));
    run.phase=RunPhase::Cancelled;
    assert!(temporary_check_detail(&run,&events,false).contains("no completed passing result was confirmed"));
}


#[test]
fn original_verification_text_requires_exact_unique_native_request_and_human_turn(){
    let basis=protocol::action_history::DiscoveryBasis{revision:protocol::revision::Revision{head:"exact".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},direction:protocol::direction::Snapshot{authoritative:None,legacy:None}};
    let mut proposal=Proposal::VerifyWorkspace{workspace:"/fixture".into(),basis:Box::new(basis),check_mode:protocol::desk::VerificationMode::Behavior,focus:Some("Check local feature".into()),exact_command:None};
    let assessment=|single:bool,other:bool|Event::DeskConversationAssessed{turn_id:2,assessment:Box::new(serde_json::from_value(serde_json::json!({"intent":"inspect","holds":[],"lift_for":[],"verify_for":["/fixture"],"single_verification_request":single,"evidence_for":if other{vec!["/different"]}else{vec![]}})).unwrap())};
    let origin=|p:&Proposal|Event::DeskEffectRequested{turn_id:2,proposal_id:"id".into(),effect:ForegroundEffect::Proposal{proposal:Box::new(p.clone()),editable_paths:vec![],start_objective:None,bounded_outcome:false,continuation:None,observed_active_job:None},invocation_id:"actual".into(),deadline_ms:0};
    let human=Event::DeskForegroundUser{turn_id:2,prompt:"Check whether the local feature works.".into()};
    let mut events=vec![Event::DeskForegroundUser{turn_id:1,prompt:"Different human request".into()},human,assessment(true,false),origin(&proposal)];
    assert_eq!(exact_verification_request(&events,"id",&proposal).as_deref(),Some("Check whether the local feature works."));
    assert!(exact_verification_request(&events,"unknown",&proposal).is_none());
    let mut duplicate=events.clone();duplicate.push(origin(&proposal));assert!(exact_verification_request(&duplicate,"id",&proposal).is_none());
    let mut duplicate=events.clone();duplicate.push(assessment(true,false));assert!(exact_verification_request(&duplicate,"id",&proposal).is_none());
    events[2]=assessment(true,true);assert!(exact_verification_request(&events,"id",&proposal).is_none()); // inconsistent mixed scope fails closed
    events[2]=assessment(false,false);assert!(exact_verification_request(&events,"id",&proposal).is_none()); // old/legacy disposition
    if let Proposal::VerifyWorkspace{check_mode,focus,exact_command,..}=&mut proposal{*check_mode=protocol::desk::VerificationMode::ExactCommand;*focus=None;*exact_command=Some("cargo test --offline".into());}
    events[1]=Event::DeskForegroundUser{turn_id:2,prompt:"Run cargo test --offline; also tell me about PRIVATE_UNRELATED_PROJECT.".into()};
    events[2]=assessment(false,true);events[3]=origin(&proposal);
    assert_eq!(exact_verification_request(&events,"id",&proposal).as_deref(),Some("cargo test --offline"));
    events[1]=Event::DeskForegroundUser{turn_id:2,prompt:"Do a check; also tell me about PRIVATE_UNRELATED_PROJECT.".into()};
    assert!(exact_verification_request(&events,"id",&proposal).is_none());
}

#[test]
fn saved_diagnostic_requires_exact_native_failed_observation(){
    use protocol::action_history::{Run,RunPhase,Check};
    let revision=protocol::revision::Revision{head:"exact".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None};
    let mut run=Run{proposal_id:"job".into(),workspace:"/fixture".into(),session:"worker".into(),turn:9,action:DispatchAction::Verify,phase:RunPhase::Finished,at:1,check:Some(Check{command:Some("saved".into()),passed:Some(false),revision:Some(revision.clone()),committed_revision:None}),commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    let call=|turn_id,id:&str,name:&str,input:&str|Event::ToolCall{turn_id,call_id:id.into(),name:name.into(),input:input.into()};
    let result=|turn_id,id:&str,name:&str,output:&str|Event::ToolResult{turn_id,call_id:id.into(),name:name.into(),output:output.into()};
    let seen=|turn_id,passed,temporary|Event::VerificationObserved{turn_id,command:"saved".into(),passed,revision:Some(revision.clone()),observed_at:None,temporary};
    let mut events=vec![call(9,"exact","verify","saved"),result(9,"exact","verify"," exact failure\nsecond line "),call(9,"exec","exec","saved"),result(9,"exec","exec","not a saved result"),seen(9,false,false)];
    assert_eq!(saved_failure_diagnostic(&run,&events).as_deref(),Some("exact failure second line"));
    events.extend([call(9,"unobserved","verify","saved"),result(9,"unobserved","verify","not observed"),seen(10,false,false)]);
    assert_eq!(saved_failure_diagnostic(&run,&events).as_deref(),Some("exact failure second line"));
    events.push(seen(9,false,true));
    assert!(saved_failure_diagnostic(&run,&events).is_none());
    events.pop();
    run.check.as_mut().unwrap().revision=None;
    assert!(saved_failure_diagnostic(&run,&events).is_none());
    run.check.as_mut().unwrap().passed=Some(true);
    assert!(saved_failure_diagnostic(&run,&events).is_none());
}
