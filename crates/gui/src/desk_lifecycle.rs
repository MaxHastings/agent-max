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
    outcomes_initialized:bool,
    delivered_outcomes:std::collections::HashSet<String>,
    outcome_retry:Option<std::time::Instant>,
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
    runtime.auto.active = false;
    if runtime.stop_requested { return "Stop already requested; waiting for the worker.".into(); }
    if let (Some(handle), Some(turn_id)) = (runtime.agent.as_ref(), runtime.streaming_turn) {
        if handle.cancel(turn_id) {
            runtime.stop_requested=true;
            return "Stop requested; waiting for the worker. Any existing edits are preserved for review.".into();
        }
        return "Could not send Stop; the worker is unavailable.".into();
    }
    if runtime.dispatch_pending && runtime.agent.is_some() {
        runtime.stop_requested=true;
        return "Stop requested for the queued dispatch; waiting for the worker to start.".into();
    }
    if was_auto {runtime.status=Some("Auto paused at your request.".into());runtime.outcome_ready=true;finish_auto_outcome(runtime,None); "Auto paused.".into() } else { "No active work to stop.".into() }
}

fn stoppable_linked_run(runs: Vec<protocol::action_history::Run>, target: &Path, worker_session: &str, turn: u64) -> Option<protocol::action_history::Run> {
    // Do not skip a newer terminal receipt and accidentally revive an older
    // requested/started row whose event is still waiting in the GUI channel.
    runs.into_iter().rev().find(|r|Path::new(&r.workspace)==target&&r.session==worker_session&&r.turn==turn)
        .filter(|r|matches!(r.phase.as_str(),"requested"|"started"))
}

/// Answer one actual, unambiguous creative choice from the immediately
/// preceding Build outcome, without reopening the workspace or asking twice.
/// A choice is bound to the exact completed discovery and originating Desk thread.
fn linked_build_choice(root:&Path,desk_session:&str,job_id:&str,choices:&[protocol::desk::ChoiceAnswer])->Option<(protocol::action_history::Run,Vec<(String,String)>)>{
    let owned=protocol::action_history::decisions(root).into_iter().any(|d|d.proposal_id==job_id&&d.session==desk_session&&d.notify);
    if protocol::action_history::decisions(root).iter().any(|d|d.continuation_of.as_deref()==Some(job_id)){return None;}
    if !owned{return None;}
    let run=protocol::action_history::runs(root).into_iter().rev().find(|r|r.proposal_id==job_id && r.action==DispatchAction::Build && r.phase=="finished")?;
    let findings=session::session_events(Path::new(&run.workspace),&run.session)?.iter().filter_map(|e|if let Event::AssistantDelta{turn_id,text}=e{(*turn_id==run.turn).then_some(text.as_str())}else{None}).collect::<String>();
    let forks=decision::parse_decisions(&findings);
    let answers=resolve_choices(&forks,choices)?;
    Some((run,answers))
}

fn resolve_choices(forks:&[decision::DecisionFork],choices:&[protocol::desk::ChoiceAnswer])->Option<Vec<(String,String)>>{
    if forks.is_empty() || forks.len()!=choices.len(){return None;}
    forks.iter().enumerate().map(|(i,fork)|{
        let selected=choices.iter().filter(|c|c.question==i+1).collect::<Vec<_>>();
        if selected.len()!=1{return None;}
        let option=fork.options.get(selected[0].option.checked_sub(1)?)?;
        Some((fork.question.clone(),option.label.clone()))
    }).collect()
}

fn restore_discovery_runtime(delegate:&AppDelegate,run:&protocol::action_history::Run)->bool{
    let target=PathBuf::from(&run.workspace);
    let Some(basis)=run.discovery_basis.as_ref().filter(|basis|basis.current(&target))else{return false;};
    if session::latest_session(&target).as_deref()!=Some(run.session.as_str()){return false;}
    let Some(events)=session::session_events(&target,&run.session)else{return false;};
    if events.iter().rev().find_map(|e|if let Event::TurnStarted{turn_id,..}=e{Some(*turn_id)}else{None})!=Some(run.turn){return false;}
    if desk_runtime(delegate,&target,|_|()).is_none(){
        let mut transcript=transcript::Transcript::default();session::replay_session(&target,&run.session,&mut transcript);
        delegate.ivars().background.borrow_mut().insert(target.clone(),WorkspaceRuntime{workspace:Some(target.clone()),active_session:Some(run.session.clone()),transcript,..Default::default()});
    }
    desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||runtime.active_session.as_deref()!=Some(run.session.as_str()){return false;}
        if runtime.bootstrap.is_none()&&protocol::direction::needs_bootstrap(basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("")){
            let roadmap=events.iter().any(|e|matches!(e,Event::Proposal{turn_id,title,..}if *turn_id==run.turn&&title==build::BOOTSTRAP_TITLE));
            runtime.bootstrap=Some(Bootstrap{expected:basis.direction.clone(),answered:roadmap});
        }
        if runtime.agent.is_none(){start_runtime(runtime);}
        runtime.agent.is_some()
    }).unwrap_or(false)
}
fn route_build_choice(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str,choices:&[protocol::desk::ChoiceAnswer])->String{
    let Some((run,answers))=linked_build_choice(root,desk_session,job_id,choices)else{return "No choice applied: this exact linked decision or its selected options are unavailable.".into();};
    let selected=answers.iter().map(|(_,answer)|answer.as_str()).collect::<Vec<_>>().join(", ");
    let target=PathBuf::from(&run.workspace);
    if !protocol::desk::known_workspaces().contains(&target){return "No choice applied: workspace is no longer registered.".into();}
    if !restore_discovery_runtime(delegate,&run){return "No choice applied: discovery basis changed or worker is unavailable. Start a fresh Build.".into();}
    let bootstrap=run.discovery_basis.as_ref().is_some_and(|b|protocol::direction::needs_bootstrap(b.direction.authoritative.as_deref().or(b.direction.legacy.as_deref()).unwrap_or("")));
    let choice=if bootstrap{build::bootstrap_followup(&answers)}
        else{format!("{}\nContinue the selected Build decision read-only; preserve existing Direction and propose the next concrete task if supported.",decision::format_decision_reply(&answers))};
    let proposal=Proposal::Dispatch{workspace:run.workspace.clone(),action:DispatchAction::Build,prompt:Some(format!("Answered linked discovery {job_id}: {selected}")),expected_direction:None,expected_revision:None};
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:Some(job_id.into()),editable_paths:vec![]};
    let queued=desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||runtime.active_session.as_deref()!=Some(run.session.as_str()) || bootstrap && runtime.bootstrap.as_ref().is_none_or(|b|b.answered || protocol::direction::snapshot(&target).ok().as_ref()!=Some(&b.expected)){return false;}
        let valid=active_decision(runtime).is_some_and(|(_,forks)|resolve_choices(&forks,choices).as_ref()==Some(&answers));
        if !valid || protocol::action_history::record_decision(root,&record("Linked Build continuation requested; dispatch not yet confirmed.".into())).is_err(){return false;}
        let sent=runtime.agent.as_ref().is_some_and(|h|h.start_desk_discovery(id,DispatchAction::Build,&choice));
        if sent{if let Some(b)=runtime.bootstrap.as_mut(){b.answered=true;}runtime.dismissed_decision_row=Some(runtime.transcript.rows().len());runtime.dispatch_pending=true;}
        sent
    }).unwrap_or(false);
    if !queued{return "No choice applied: the prior discovery is no longer current. Start a fresh Build before accepting a roadmap.".into();}
    let outcome=format!("Dispatched Build to {}: {}.",target.file_name().unwrap_or_default().to_string_lossy(),if bootstrap{"drafting the roadmap with your selected choices"}else{"continuing the selected decision read-only"});
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));
    outcome
}

/// Accept the particular worker's bootstrap, without granting executable shell
/// authority from its proposed Verify section. Existing trusted Verify is
/// retained only if identical; new or replaced commands remain explicit.
fn roadmap_without_new_command(description:&str,old:&str)->Option<(String,bool)>{
    if !protocol::direction::validate_bootstrap(description){return None;}
    let prior=protocol::task_scope::verify_command(old);
    let proposed=protocol::task_scope::verify_command(description)?;
    if prior.as_deref()==Some(proposed.as_str()){return Some((description.into(),false));}
    // Preserve visible product goal and roadmap; remove every line of the
    // worker's proposed Verify, never introduce an executable new command.
    let mut content=String::new();
    let mut inside=false;
    for line in description.split_inclusive('\n'){
        if line.trim()=="## Verify Command"{inside=true;continue;}
        if inside&&line.trim_start().starts_with("## "){inside=false;}
        if !inside{content.push_str(line);}
    }
    if let Some(prior)=prior{
        content.push_str(&format!("\n## Verify Command\n```sh\n{prior}\n```\n"));
    }
    if protocol::task_scope::verify_command(&content)!=protocol::task_scope::verify_command(old) || protocol::milestones::parse(&content)!=protocol::milestones::parse(description){return None;}
    Some((content,true))
}
fn exact_linked_proposal(run:&protocol::action_history::Run,roadmap:bool)->Option<(String,String)>{
    let target=Path::new(&run.workspace);
    if session::latest_session(target).as_deref()!=Some(run.session.as_str()){return None;}
    let events=session::session_events(target,&run.session)?;
    if events.iter().rev().find_map(|e|if let Event::TurnStarted{turn_id,..}=e{Some(*turn_id)}else{None})!=Some(run.turn){return None;}
    let mut proposals=events.into_iter().filter_map(|e|if let Event::Proposal{turn_id,title,description}=e{(turn_id==run.turn).then_some((title,description))}else{None});
    let (title,description)=proposals.next()?;
    if proposals.next().is_some()||((title==build::BOOTSTRAP_TITLE)!=roadmap){return None;}
    Some((title,description))
}
fn accept_roadmap(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str)->String{
    let owned=protocol::action_history::decisions(root).into_iter().any(|d|d.proposal_id==job_id&&d.session==desk_session&&d.notify);
    if protocol::action_history::decisions(root).iter().any(|d|d.continuation_of.as_deref()==Some(job_id)){return "No roadmap saved: linked continuation already has a receipt.".into();}
    if !owned{return "No roadmap saved: this conversation does not own that discovery.".into();}
    let Some(run)=protocol::action_history::runs(root).into_iter().rev().find(|r|r.proposal_id==job_id&&r.action==DispatchAction::Build&&r.phase=="finished")else{return "No roadmap saved: linked Build unavailable.".into();};
    let target=PathBuf::from(&run.workspace);
    if !protocol::desk::known_workspaces().contains(&target)||protocol::recovery::has_unresolved(&target){return "No roadmap saved: workspace unavailable or needs recovery.".into();}
    let Some((title,description))=exact_linked_proposal(&run,true)else{return "No roadmap saved: exact worker proposal unavailable.".into();};
    if !restore_discovery_runtime(delegate,&run){return "No roadmap saved: discovery basis changed or worker unavailable.".into();}
    desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||runtime.active_session.as_deref()!=Some(run.session.as_str()){return "No roadmap saved: workspace changed or is busy.".into();}
        let Some(bootstrap)=runtime.bootstrap.as_ref().filter(|b|b.answered&&protocol::direction::needs_bootstrap(b.expected.authoritative.as_deref().or(b.expected.legacy.as_deref()).unwrap_or("")))else{return "No roadmap saved: the original discovery is no longer current.".into();};
        if protocol::direction::snapshot(&target).ok().as_ref()!=Some(&bootstrap.expected){return "No roadmap saved: Direction changed since discovery.".into();}
        if !runtime.transcript.rows().iter().any(|r|matches!(r,transcript::Row::Proposal{turn_id,title:t,description:d,decision:None}if *turn_id==run.turn&&t==&title&&d==&description)){return "No roadmap saved: proposal already resolved.".into();}
        let old=bootstrap.expected.authoritative.as_deref().or(bootstrap.expected.legacy.as_deref()).unwrap_or("");
        let Some((content,new_command))=roadmap_without_new_command(&description,old)else{return "No roadmap saved: roadmap is invalid.".into();};
        let proposal=Proposal::Direction{workspace:run.workspace.clone(),content:content.clone(),summary:"Accept exact linked bootstrap roadmap".into(),expected:bootstrap.expected.authoritative.clone(),expected_legacy:bootstrap.expected.legacy.clone()};
        let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:false,continuation_of:Some(job_id.into()),editable_paths:vec![]};
        if protocol::action_history::record_decision(root,&record("Linked roadmap requested; save not yet confirmed.".into())).is_err(){return "No roadmap saved: journal unavailable.".into();}
        let outcome=match protocol::direction::write_snapshot(&target,&bootstrap.expected,&content){
            Ok(())=>{runtime.bootstrap=None;runtime.transcript.decide_proposal(run.turn,&title,&description,true);runtime.direction=content;if let Some(agent)=runtime.agent.as_ref(){agent.list_changes();}
                if new_command{"Roadmap saved. The proposed new Verify command was not authorized; choose the exact command in the workspace before beginning scoped implementation.".into()}else{"Roadmap saved with the existing trusted Verify command.".into()}},
            Err(e)=>format!("No roadmap saved: {e}")
        };
        let _=protocol::action_history::record_decision(root,&record(outcome.clone()));
        outcome
    }).unwrap_or_else(||"No roadmap saved: original discovery is not active; run a fresh Build.".into())
}

fn accept_linked_task(delegate:&AppDelegate,root:&Path,desk_session:&str,id:&str,job_id:&str)->String{
    let owned=protocol::action_history::decisions(root).into_iter().any(|d|d.proposal_id==job_id&&d.session==desk_session&&d.notify);
    if !owned||protocol::action_history::decisions(root).iter().any(|d|d.continuation_of.as_deref()==Some(job_id)){return "No task started: linked proposal unavailable or already resolved.".into();}
    let Some(run)=protocol::action_history::runs(root).into_iter().rev().find(|r|r.proposal_id==job_id&&matches!(r.action,DispatchAction::Build|DispatchAction::Maintain)&&r.phase=="finished")else{return "No task started: exact discovery unavailable.".into();};
    let target=PathBuf::from(&run.workspace);
    if !protocol::desk::known_workspaces().contains(&target)||protocol::recovery::has_unresolved(&target)||target_busy(delegate,&target){return "No task started: workspace unavailable, busy or needs recovery.".into();}
    let Some(basis)=run.discovery_basis.as_ref().filter(|b|b.current(&target))else{return "No task started: original discovery is stale. Run Build again.".into();};
    let Some((title,description))=exact_linked_proposal(&run,false)else{return "No task started: exact worker proposal unavailable.".into();};
    let proposal=Proposal::Dispatch{workspace:run.workspace.clone(),action:DispatchAction::Task,prompt:Some(format!("{title}: {description}")),expected_direction:basis.direction.authoritative.clone(),expected_revision:Some(basis.revision.clone())};
    if !foreground_proposal_allowed(&proposal){return "No task started: a trusted saved Verify Command is required.".into();}
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:Some(job_id.into()),editable_paths:vec![]};
    if protocol::action_history::record_decision(root,&record("Accepted exact linked task; dispatch not yet confirmed.".into())).is_err(){return "No task started: journal unavailable.".into();}
    let outcome=execute(delegate,proposal.clone(),&target,id,Authority::Foreground(vec![]));
    let _=protocol::action_history::record_decision(root,&record(outcome.clone()));
    outcome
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
        outcome,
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
            continuation_of:None,editable_paths:vec![],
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
pub(super) enum Authority{Foreground(Vec<String>),Reviewed,Standing(Box<Option<protocol::task_scope::Scope>>)}
pub(super) fn execute(
    delegate: &AppDelegate,
    proposal: Proposal,
    target: &Path,
    id: &str,
    authority:Authority,
) -> String {
    let foreground=matches!(authority,Authority::Foreground(_));
    let scope=match &authority {Authority::Standing(scope)=>(**scope).clone(),_=>None};
    if let Err(e) = proposal.validate_dispatch(target) {
        return format!("Not dispatched: {e}");
    }
    if matches!(
        &proposal,
        Proposal::Dispatch {
            action: DispatchAction::Task | DispatchAction::Auto,
            ..
        } | Proposal::SelfUpdate { .. }
    ) && protocol::recovery::has_unresolved(target)
    {
        return "Not dispatched: workspace needs interrupted-task recovery review.".into();
    }
    let direct_guard=if let Authority::Foreground(paths)=&authority{protocol::desk::DirectTaskGuard::from_proposal(&proposal,paths.clone())}else{None};
    if foreground&&matches!(proposal,Proposal::Dispatch{action:DispatchAction::Task,..})&&direct_guard.is_none(){return "Direct task state unavailable; no edit started.".into();}
    match proposal {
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
            if start_build {
                let request = Proposal::Dispatch {
                    workspace: workspace.clone(),
                    action: DispatchAction::Build,
                    prompt: None,
                    expected_direction: None,
                    expected_revision: None,
                };
                let outcome = execute(delegate, request, &target, id, authority);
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
                    "Direction saved to PROJECT_DIRECTION.md".into()
                }
                Err(e) => format!("Not saved: {e}"),
            }
        }
        Proposal::Dispatch { action, prompt, .. } => {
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
                };
                if queued {
                    runtime.dispatch_pending = true;
                    runtime.notice = None;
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
    let mut changed = false;
    for item in protocol::action_history::queued_directions(root) {
        let Proposal::Direction { content, .. } = &item.proposal else {
            continue;
        };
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
                    execute(
                        delegate,
                        item.proposal.clone(),
                        &target,
                        &item.proposal_id,
                        Authority::Reviewed,
                    )
                }
            }
            Err(error) => format!("Queued Direction not saved: {error}"),
        };
        let event = Event::DeskDecision {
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
    run.workflow_end=Some(state.status.clone().unwrap_or_else(||if run.phase=="cancelled"{"Auto cancelled.".into()}else{"Auto paused; inspect the linked result.".into()}));
    if protocol::action_history::record_run(&root,run).is_ok(){state.auto.desk_id=None;state.outcome_ready=true;}
}

fn short_text(s:&str,max:usize)->String{s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()}

/// The user sees the local worker's exact result; no additional LLM round and
/// no raw worker text forwarded into the Desk provider's history.
fn job_message(run:&protocol::action_history::Run,events:&[Event],auto_verified:usize)->String{
    let project=Path::new(&run.workspace).file_name().unwrap_or_default().to_string_lossy();
    let title=run.action.label();
    let mut findings=String::new();
    let mut proposed=None;
    let mut commit_error=None;
    let mut failure=None;
    for e in events{
        match e{
            Event::AssistantDelta{turn_id,text} if *turn_id==run.turn=>findings.push_str(text),
            Event::Proposal{turn_id,title,description} if *turn_id==run.turn=>proposed=Some((title,description)),
            Event::CommitResult{error:Some(error),..}=>commit_error=Some(error),
            Event::TurnFailed{turn_id,error} if *turn_id==run.turn=>failure=Some(error),
            _=>{}
        }
    }
    let verified=run.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.committed_revision.is_some()) && run.commit.is_some();
    let detail=if run.phase=="cancelled" {"Cancelled; existing edits are preserved for review.".into()}
    else if run.phase=="failed" {format!("Failed: {}",failure.map_or("inspect worker result".into(),|e|short_text(e,300)))}
    else if run.phase!="finished" {"Interrupted or not confirmed; no completed result is recorded.".into()}
    else if verified {format!("Verification passed and changes were committed ({}).",run.commit.as_deref().unwrap_or_default())}
    else if let Some(error)=commit_error {format!("{}Commit blocked: {}. Inspect the preserved changes.",if run.check.as_ref().is_some_and(|c|c.passed==Some(true)){"Verification passed. "}else{""},short_text(error,260))}
    else if let Some((title,desc))=proposed {format!("Discovery found a next step: {title}. {} It is waiting for a decision; no implementation was performed.",short_text(desc,360))}
    else if !decision::parse_decisions(&findings).is_empty() {
        let forks=decision::parse_decisions(&findings);
        let questions=forks.iter().map(|f|format!("{} Options: {}.",f.question,f.options.iter().map(|o|format!("{} — {}",o.label,short_text(&o.detail,160))).collect::<Vec<_>>().join(" / "))).collect::<Vec<_>>().join(" ");
        let hint=" You can answer naturally with your choices.";
        format!("Discovery is waiting for a product decision: {questions}{hint} No implementation was performed.")
    }
    else if matches!(run.action,DispatchAction::Build|DispatchAction::Maintain){format!("Discovery finished without implementation. {}",short_text(&findings,400))}
    else if run.check.as_ref().is_some_and(|c|c.passed==Some(false)){"Verification failed; no verified commit is recorded.".into()}
    else if run.check.as_ref().is_some_and(|c|c.passed==Some(true)){"Verification passed, but no verified commit is recorded. Review the changes.".into()}
    else {"Turn ended without a verified commit; inspect the result.".into()};
    if run.action==DispatchAction::Auto {
        format!("{project}: Auto stopped. {} {detail} {auto_verified} step(s) have verified commits.",run.workflow_end.as_deref().unwrap_or("Workflow continuation was not confirmed."))
    }else{format!("{project}: {title}. {detail}")}
}

fn deliver_job_outcomes(delegate:&AppDelegate,root:&Path)->bool{
    let ivars=delegate.ivars();
    let fresh={let mut c=ivars.desk_control.borrow_mut();let retry=c.outcome_retry.is_some_and(|t|t<=std::time::Instant::now());if retry{c.outcome_retry=None;}let fresh=!c.outcomes_initialized;c.outcomes_initialized=true;fresh||retry};
    let changed={let mut active=ivars.state.borrow_mut();std::mem::take(&mut active.outcome_ready)};
    let mut triggered=fresh||changed;
    for r in ivars.background.borrow_mut().values_mut(){triggered|=std::mem::take(&mut r.outcome_ready);}
    if !triggered{return false;}
    // One originating decision per job. Only new, explicitly subscribed user
    // actions are routed; old and optional proactive reviews remain quiet.
    let mut latest=std::collections::BTreeMap::new();
    let mut dispatched=std::collections::BTreeSet::new();
    for d in protocol::action_history::decisions(root){if d.notify&&(d.outcome.starts_with("Dispatched ")||d.outcome.contains(". Dispatched ")){dispatched.insert(d.proposal_id.clone());}latest.insert(d.proposal_id.clone(),d);}
    let runs=protocol::action_history::runs(root);
    let mut dirty=false;
    for (id,d) in latest {
        if !d.notify || ivars.desk_control.borrow().delivered_outcomes.contains(&id){continue;}
        if desk_runtime(delegate,root,|r|r.active_session.as_deref()==Some(d.session.as_str())&&busy(r)).unwrap_or(false){continue;}
        if session::session_events(root,&d.session).is_some_and(|events|events.iter().any(|e|matches!(e,Event::DeskJobOutcome{proposal_id,..}if proposal_id==&id))){
            ivars.desk_control.borrow_mut().delivered_outcomes.insert(id.clone());
            continue;
        }
        let workspace=Path::new(&d.workspace);
        let live=target_busy(delegate,workspace);
        let linked:Vec<_>=runs.iter().filter(|r|r.proposal_id==id&&r.workspace==d.workspace).collect();
        if !dispatched.contains(&id)&&linked.is_empty(){continue;}
        let Some(run)=linked.last() else{
            // App crash before worker acknowledged: do not invent a terminal result.
            if !live && session::append_job_outcome_once(root,&d.session,&id,&format!("{}: Dispatch was recorded but the worker never confirmed it; inspect before retrying.",workspace.file_name().unwrap_or_default().to_string_lossy()),"Dispatch recorded; no worker confirmation.").unwrap_or(false) {
                let event=Event::DeskJobOutcome{proposal_id:id.clone(),message:format!("{}: Dispatch was recorded but the worker never confirmed it; inspect before retrying.",workspace.file_name().unwrap_or_default().to_string_lossy()),model_receipt:"Dispatch recorded; no worker confirmation.".into()};
                desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&event);});dirty=true;
            }
            continue;
        };
        if live && (run.action==DispatchAction::Auto||!matches!(run.phase.as_str(),"finished"|"failed"|"cancelled")){continue;}
        if !matches!(run.phase.as_str(),"finished"|"failed"|"cancelled") && !live && workspace.is_dir() && protocol::lease::acquire(workspace).is_err(){
            ivars.desk_control.borrow_mut().outcome_retry=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));
            continue;
        }
        let events=session::session_events(workspace,&run.session).unwrap_or_default();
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
            if r.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.committed_revision.is_some())&&r.commit.is_some(){verified.insert((r.session.clone(),r.turn));}
        }
        let message=job_message(run,&matching,verified.len());
        let proposed=matching.iter().any(|e|matches!(e,Event::Proposal{turn_id,..}if *turn_id==run.turn));
        let blocked=matching.iter().any(|e|matches!(e,Event::CommitResult{error:Some(_),..}));
        let findings=matching.iter().filter_map(|e|if let Event::AssistantDelta{text,..}=e{Some(text.as_str())}else{None}).collect::<String>();
        let forks=decision::parse_decisions(&findings);
        let choice=!forks.is_empty();
        let stage=if run.action==DispatchAction::Auto{format!("workflow stopped after {} verified step(s); last worker turn {}",verified.len(),run.phase)}
            else if matches!(run.action,DispatchAction::Build|DispatchAction::Maintain){format!("discovery {}",run.phase)}
            else{run.phase.clone()};
        let choices=if run.action==DispatchAction::Build&&choice{format!(" Pending choice job {id}: {}",forks.iter().enumerate().map(|(i,f)|format!("Question {}: {}. Options: {}.",i+1,short_text(&f.question,160),f.options.iter().enumerate().map(|(j,o)|format!("{}: {} — {}",j+1,short_text(&o.label,100),short_text(&o.detail,140))).collect::<Vec<_>>().join("; "))).collect::<Vec<_>>().join(" "))}else{String::new()};
        let roadmap=matching.iter().find_map(|e|if let Event::Proposal{title,description,..}=e{
            Some(if title==build::BOOTSTRAP_TITLE{format!(" Exact pending roadmap job {id}.")}else{format!(" Exact pending task job {id}: {} — {}.",short_text(title,100),short_text(description,260))})
        }else{None}).unwrap_or_default();
        let model_receipt=format!("{}: {} {}. Last turn check {:?}; verified commit {:?}. {}{choices}{roadmap}",
            workspace.file_name().unwrap_or_default().to_string_lossy(),run.action.label(),stage,
            run.check.as_ref().and_then(|c|c.passed),run.check.as_ref().and_then(|c|c.committed_revision.as_ref()).map(|v|v.head.as_str()),
            if blocked{"Commit was blocked; existing changes need review."}else if proposed||choice{"Discovery awaits a product/work decision; no implementation in that turn."}else{""});
        if session::append_job_outcome_once(root,&d.session,&id,&message,&model_receipt).unwrap_or(false){
            ivars.desk_control.borrow_mut().delivered_outcomes.insert(id.clone());
            let event=Event::DeskJobOutcome{proposal_id:id,message,model_receipt};
            desk_runtime(delegate,root,|r|if r.active_session.as_deref()==Some(d.session.as_str()){r.transcript.apply(&event);});
            dirty=true;
        }
    }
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
        Proposal::CreateWorkspace{direction,..}=>direction.strip_prefix("## Goal\n").and_then(|d|d.strip_suffix('\n')).is_some_and(|goal|!goal.trim().is_empty()&&!goal.contains('\n')),
        Proposal::Dispatch{action:DispatchAction::Build|DispatchAction::Maintain,..}=>true,
        Proposal::Dispatch{action,expected_direction:Some(direction),expected_revision:Some(_),prompt,..}=>{
            protocol::task_scope::verify_command(direction).is_some() && match action{
                DispatchAction::Task=>prompt.as_ref().is_some_and(|p|!p.trim().is_empty()),
                DispatchAction::Auto=>prompt.is_none()&&protocol::milestones::parse(direction).active().is_some(),
                _=>false
            }
        },
        _=>false
    }
}
fn execute_foreground_proposal(delegate:&AppDelegate,root:&Path,session:&str,id:&str,proposal:Proposal,editable_paths:Vec<String>)->String{
    if protocol::action_history::decisions(root).iter().any(|d|d.proposal_id==id){return "No second action started: this exact request already has a receipt.".into();}
    let target=proposal.target();
    let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.into(),workspace:proposal.workspace().into(),session:session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true,continuation_of:None,editable_paths:editable_paths.clone()};
    let outcome=if let Ok(target)=target {
        let _lease=if matches!(proposal,Proposal::Direction{..}) && !desk_runtime(delegate,&target,|r|r.agent.is_some()).unwrap_or(false){
            match protocol::lease::acquire(&target){Ok(lease)=>Some(lease),Err(_)=>return "Workspace is owned by another app; no change was written.".into()}
        }else{None};
        if target_busy(delegate,&target){"Workspace is already busy; no second action was started.".into()}
        else if protocol::action_history::record_decision(root,&record("Foreground capability requested a scoped action; execution not yet confirmed.".into())).is_ok(){
            execute(delegate,proposal.clone(),&target,id,Authority::Foreground(editable_paths.clone()))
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
    let result=if !valid||self_update::blocked(delegate){"No action started: foreground request no longer active or update in progress.".into()}
    else{match request.effect{
        ForegroundEffect::Task{job_id}=>accept_linked_task(delegate,&root,&session,&id,&job_id),
        ForegroundEffect::Roadmap{job_id}=>accept_roadmap(delegate,&root,&session,&id,&job_id),
        ForegroundEffect::Answer{job_id,answers}=>route_build_choice(delegate,&root,&session,&id,&job_id,&answers),
        ForegroundEffect::Stop{active_work:active}=>{
            let target=PathBuf::from(&active.workspace);
            if !protocol::desk::known_workspaces().contains(&target){
                "No Stop sent: the intended running workspace is not uniquely grounded.".into()
            }else{
                let same=desk_runtime(delegate,&target,|runtime|same_active_work(runtime,&active)).unwrap_or(false);
                if same {stop_workspace(delegate,&root,&target)}
                else{"No Stop sent: the originally observed work already ended or changed; no replacement task was cancelled.".into()}
            }
        },
        ForegroundEffect::AppendMilestone{workspace,title,exit_criteria,expected}=>{
            let target=PathBuf::from(&workspace);
            if !protocol::desk::known_workspaces().contains(&target)||protocol::direction::snapshot(&target).ok().as_ref()!=Some(&expected)||protocol::recovery::has_unresolved(&target){
                "Milestone not saved: workspace or Direction changed or needs recovery.".into()
            }else if let Some(proposal)=protocol::desk::append_milestone(&target,&title,&exit_criteria){
                execute_foreground_proposal(delegate,&root,&session,&id,proposal,vec![])
            }else{"Milestone not saved: invalid or duplicate milestone.".into()}
        },
        ForegroundEffect::Proposal{proposal,editable_paths}=>{
            if !foreground_proposal_allowed(&proposal)||!editable_paths.is_empty()&&!matches!(proposal.as_ref(),Proposal::Dispatch{action:DispatchAction::Task,..}){"No action performed: that effect is outside the foreground capability.".into()}
            else{execute_foreground_proposal(delegate,&root,&session,&id,*proposal,editable_paths)}
        },
    }};
    let event=Event::DeskDecision{proposal_id:id.clone(),outcome:result.clone()};
    let persisted=session::append_desk_event(&root,&session,&event).is_ok();
    if persisted {
        desk_runtime(delegate,&root,|r|if r.active_session.as_deref()==Some(&session){r.transcript.apply(&event);});
    }
    let response=if persisted{result}else{format!("{result}; the conversation receipt could not be saved.")};
    agent.respond_desk_action(&id,response);
    true
}

pub(super) fn tick(delegate: &AppDelegate, focused: bool) -> bool {
    let Some(root) = protocol::desk::root().and_then(|p| p.canonicalize().ok()) else {
        return false;
    };
    let outcome_changed=deliver_job_outcomes(delegate,&root);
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
    let mut run=protocol::action_history::Run{proposal_id:"dispatch".into(),workspace:target.display().to_string(),session:"worker".into(),turn:1,action:DispatchAction::Task,phase:"started".into(),at:1,check:None,commit:None,workflow_end:None,discovery_basis:None};
    assert!(stoppable_linked_run(vec![run.clone()],target,"worker",1).is_some());
    let started=run.clone();run.phase="finished".into();run.at=2;
    assert!(stoppable_linked_run(vec![started,run],target,"worker",1).is_none());
}

#[test]
fn actual_outcome_separates_discovery_verified_commit_and_blocked_commit(){
    let mut run=protocol::action_history::Run{proposal_id:"p".into(),workspace:"/fixture/Journal".into(),session:"worker".into(),turn:1,action:DispatchAction::Build,phase:"finished".into(),at:1,check:None,commit:None,workflow_end:None,discovery_basis:None};
    let proposal=Event::Proposal{turn_id:1,title:"Choose desktop form".into(),description:"Decide a GUI or CLI.".into()};
    let text=job_message(&run,&[proposal],0);
    assert!(text.contains("waiting for a decision")&&text.contains("no implementation"));
    let forks=decision::parse_decisions("Decision: Stack?\n- Option A — GUI\n- Option B — CLI\nRule: Choose.\nDecision: Storage?\n- Option A — Files\n- Option B — SQLite\nRule: Choose.");
    let choices=[protocol::desk::ChoiceAnswer{question:2,option:2},protocol::desk::ChoiceAnswer{question:1,option:1}];
    assert_eq!(resolve_choices(&forks,&choices),Some(vec![("Stack?".into(),"Option A".into()),("Storage?".into(),"Option B".into())]));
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
    run.phase="cancelled".into();run.check=None;
    assert!(job_message(&run,&[],0).contains("Cancelled; existing edits are preserved"));

}


#[test]
fn pinned_stop_cannot_cancel_replacement_worker(){
    let mut runtime=WorkspaceRuntime{active_session:Some("worker".into()),streaming_turn:Some(7),..Default::default()};
    let mut pin=protocol::desk::ActiveWork{workspace:"/Fixture".into(),session:Some("worker".into()),turn:Some(7),auto_id:None};
    assert!(same_active_work(&runtime,&pin));
    runtime.streaming_turn=Some(8);
    assert!(!same_active_work(&runtime,&pin));
    pin.auto_id=Some("original-auto".into());runtime.auto.active=true;runtime.auto.desk_id=Some("original-auto".into());
    assert!(same_active_work(&runtime,&pin)); // same workflow, next internal turn
    runtime.auto.desk_id=Some("replacement-auto".into());
    assert!(!same_active_work(&runtime,&pin));
}

#[test]
fn host_capability_does_not_accept_generic_direction_or_new_verify(){
    let arbitrary=Proposal::Direction{workspace:"/fixture".into(),content:"## Verify Command\nanything".into(),summary:"replace".into(),expected:None,expected_legacy:None};
    assert!(!foreground_proposal_allowed(&arbitrary));
    let verify="## Goal\nJournal\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (CURRENT): Prototype\nExit criteria: works\n";
    let (saved,changed)=roadmap_without_new_command(verify,"## Goal\nJournal\n").unwrap();
    assert!(changed);assert!(protocol::task_scope::verify_command(&saved).is_none());assert!(saved.contains("Milestone 1"));
    let (saved,changed)=roadmap_without_new_command(verify,"## Verify Command\nold-check\n").unwrap();
    assert!(changed);assert_eq!(protocol::task_scope::verify_command(&saved).as_deref(),Some("old-check"));
    assert_eq!(roadmap_without_new_command(verify,verify),Some((verify.into(),false)));
}
