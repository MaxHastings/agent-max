use super::*;
use std::collections::HashSet;

#[derive(Debug, Default)]
pub(super) struct AutoState {
    pub active: bool,
    pub objective: Option<protocol::action_history::Objective>,
    pub pending_result:Option<(u64,protocol::planning::Result)>,
    pub step: usize,
    pub phase: String,
    pub scope: Option<String>,
    pub direction_revision: Option<String>,
    pub standing_scope: Option<protocol::task_scope::Scope>,
    pub desk_id:Option<String>,
    pub foreground:bool,
    pub running: bool,
    pub progress: bool,
    pub verified:bool,
    pub pending_proposal: Option<(u64, String, String)>,
    pub seen: HashSet<String>,
}

impl AutoState {
    fn next(&mut self) -> Result<Option<(u64, String, String)>, &'static str> {
        if self.running {
            if !self.progress||!self.verified {
                return Err("No verified committed progress observed.");
            }
            self.running = false;
            self.progress = false;
            self.verified=false;
            self.step += 1;
            return Ok(None);
        }
        let proposal = self
            .pending_proposal
            .take()
            .ok_or("No next task proposed.")?;
        let key = proposal
            .2
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if !self.seen.insert(key) {
            return Err("Repeated task. Review progress.");
        }
        self.running = true;
        self.progress = false;
            self.verified=false;
        Ok(Some(proposal))
    }
}

pub(super) fn advance_auto_loop(state: &mut WorkspaceRuntime) {
    if !state.auto.active {
        return;
    }
    if state.auto.objective.is_some(){advance_objective(state);return;}
    let Some(handle) = state.agent.clone() else {
        state.auto.active = false;
        return;
    };
    let milestone = active_milestone_summary(state);
    let current_direction=state.workspace.as_deref().and_then(protocol::direction::read).map(|doc|doc.text);
    let revoked=state.auto.standing_scope.as_ref().is_some_and(|scope|
        state.workspace.as_deref().is_none_or(|root|scope.validate_authorization(root).is_err()));
    let action = if revoked{Err("Standing permission was revoked.")}
    else if current_direction!=state.auto.direction_revision {
        Err("Project Direction changed.")
    } else if active_decision(state).is_some()||advance_card(state).is_some() {
        Err("Decision needed.")
    } else if milestone != state.auto.scope {
        Err("Milestone changed.")
    } else {
        state.auto.next()
    };
    match action {
        Err(reason) => {
            state.auto.active = false;
            state.status = Some(format!("Auto paused · {reason}"));
        }
        Ok(Some((id, title, description))) => {
            state
                .transcript
                .decide_proposal(id, &title, &description, true);
            state.auto.phase = format!("Step {} · Running: {title}", state.auto.step);
            let queued = if let Some(id)=&state.auto.desk_id{
                let scope=state.auto.standing_scope.clone().map(|mut scope|{
                    scope.expected_revision=state.workspace.as_deref().and_then(protocol::revision::capture);scope
                });
                let direct_guard=if state.auto.foreground {
                    state.workspace.as_deref().and_then(|root|{
                        let direction=protocol::direction::read_authoritative(root).ok()?;
                        protocol::task_scope::verify_command(direction.as_deref()?)?;
                        let revision=protocol::revision::capture(root)?;
                        Some(protocol::desk::DirectTaskGuard{workspace:root.to_string_lossy().into(),direction,revision,named_paths:vec![]})
                    })
                }else{None};
                if state.auto.foreground&&direct_guard.is_none(){false}
                else{
                    let authority=if let Some(guard)=direct_guard{protocol::desk::TaskAuthority::Foreground{guard}}
                    else if let Some(scope)=scope{protocol::desk::TaskAuthority::Standing{scope}}
                    else{protocol::desk::TaskAuthority::Reviewed};
                    handle.run_desk_task(id,protocol::desk::DispatchAction::Auto,&title,&description,authority)
                }
            }else{handle.run_approved_task(&title,&description)};
            state.dispatch_pending=queued;
            if !queued{state.auto.active=false;state.status=Some("Auto paused: worker unavailable.".into());}
        }
        Ok(None) => {
            let maintenance = (state.auto.step - 1).is_multiple_of(3);
            let (label, prompt) = if maintenance {
                ("Periodic Maintain", maintain::prompt(milestone.as_deref()))
            } else {
                ("Discovering next step", auto::prompt(milestone.as_deref()))
            };
            state.auto.phase = format!("Step {} · {label}…", state.auto.step);
            state.dispatch_pending=if let Some(id)=&state.auto.desk_id{handle.start_desk_discovery(id,protocol::desk::DispatchAction::Auto,&prompt)}else{handle.start_discovery(&prompt,true)};
            if !state.dispatch_pending{state.auto.active=false;state.status=Some("Auto paused: worker unavailable.".into());}
        }
    }
}

pub(super) fn advance_card(state:&WorkspaceRuntime)->Option<Value>{
    if state.streaming_turn.is_some(){return None;}
    let (row,entry)=state.transcript.rows().iter().enumerate().rev().take_while(|(_,r)|!matches!(r,transcript::Row::Prompt(_))).find(|(_,r)|matches!(r,transcript::Row::Planning{..}))?;
    if state.dismissed_decision_row.is_some_and(|d|d>row){return None;}
    let transcript::Row::Planning{turn_id,result:protocol::planning::Result::Advance{evidence},..}=entry else{return None;};
    let root=state.workspace.as_ref()?;
    let session=state.active_session.as_deref()?;
    let (_,run)=current_local_discovery(root,session,*turn_id)?;
    let basis=run.discovery_basis.as_ref()?;
    let source=basis.direction.authoritative.as_deref()?;
    let valid=protocol::task_scope::verify_command(source).is_some()&&basis.current(root)&&matches!(protocol::milestones::state(source),protocol::milestones::State::Ready(_))&&protocol::milestones::advance(source).is_some();
    let plan=protocol::milestones::parse(source);
    let current=plan.active()?;
    let mut label=format!("Complete M{} · {}",current.number,current.title);
    if let Some(next)=plan.next(){label.push_str(&format!(" and start M{} · {}",next.number,next.title));}
    Some(json!({"row":row,"valid":valid,"label":label,"root":root,"session":session,"evidence":evidence,"job_id":run.proposal_id,"turn":run.turn}))
}
pub(super) fn load_pending(state: &mut WorkspaceRuntime) {
    let found=state.workspace.as_deref().and_then(|root|protocol::recovery::sole_pending(root).ok().flatten());
    if let Some((session,pending))=found {state.pending_session=Some(session);state.pending=Some(pending);}
    else{state.pending_session=None;state.pending=None;}
}

#[test]
fn progress_not_round_count_controls_auto() {
    let mut state = AutoState::default();
    for n in 0..12 {
        state.pending_proposal = Some((n, "task".into(), format!("Change {n}")));
        assert!(state.next().unwrap().is_some());
        state.progress = true;state.verified=true;
        assert!(state.next().unwrap().is_none());
    }
    assert!(state.next().is_err());
    state.pending_proposal = Some((20, "renamed".into(), "change   1".into()));
    assert!(state.next().is_err());
    state.running = true;
    assert!(state.next().is_err());
}

#[test]
fn prose_cannot_authorize_milestone_transition(){
    let mut state=WorkspaceRuntime{workspace:Some(PathBuf::from(".")),..Default::default()};
    state.transcript.apply(&Event::AssistantDelta{turn_id:1,text:"Decision: Advance to the next milestone?".into()});
    assert!(advance_card(&state).is_none());
}


use protocol::action_history::{Objective,ObjectiveStage,DiscoveryBasis,RunPhase};

fn objective_checkpoint(objective:&Objective)->bool{
    protocol::desk::root().is_some_and(|root|protocol::action_history::record_objective(&root,objective).is_ok())
}
pub(super) fn stop_objective(state:&mut WorkspaceRuntime,stage:ObjectiveStage,detail:&str){
    if let Some(o)=state.auto.objective.as_mut(){
        o.stage=stage;o.detail=detail.into();let saved=objective_checkpoint(o);
        state.status=Some(if saved{format!("Project objective: {detail}")}else{format!("Project objective halted locally, but durable stop could not be saved: {detail}. Do not resume until journal is repaired.")});
    }
    state.auto.active=false;
}
pub(super) fn mark_objective_stop_requested(state:&mut WorkspaceRuntime)->bool{
    let Some(o)=state.auto.objective.as_mut().filter(|o|o.stage.active())else{return true;};
    o.stop_requested=true;
    o.detail="Stop requested; awaiting actual worker result".into();
    objective_checkpoint(o)
}
/// A Stop request blocks subsequent work immediately, but the worker's actual
/// terminal fact determines what happened to the in-flight step.
pub(super) fn finish_requested_stop(state:&mut WorkspaceRuntime){
    let Some(o)=state.auto.objective.clone().filter(|o|o.stop_requested&&o.stage.active())else{return;};
    let run=latest_objective_run(&o);
    let root=Path::new(&o.workspace);
    let (stage,detail)=stop_disposition(&o,run.as_ref(),protocol::revision::capture(root).as_ref());
    if stage==ObjectiveStage::Completed{
        if let Some(obj)=state.auto.objective.as_mut(){if let Some(basis)=DiscoveryBasis::capture(root){obj.basis=basis;}}
    }
    stop_objective(state,stage,detail)
}
pub(super) fn stop_disposition(o:&Objective,run:Option<&protocol::action_history::Run>,current:Option<&protocol::revision::Revision>)->(ObjectiveStage,&'static str){
    match run.map(|r|r.phase){
        Some(RunPhase::Cancelled)=>(ObjectiveStage::Cancelled,"Stopped at your request. Worker confirmed cancellation; existing edits are preserved."),
        Some(RunPhase::Finished) if o.bounded_outcome&&run.is_some_and(|r|r.verified_commit()&&current.is_some()&&r.check.as_ref().and_then(|c|c.committed_revision.as_ref())==current)=>(ObjectiveStage::Completed,"The verified commit completed before Stop took effect; no further work was started."),
        Some(RunPhase::Finished)=>(ObjectiveStage::Cancelled,"The in-flight worker step finished before Stop took effect; no further steps were started. Check the actual result."),
        Some(RunPhase::Failed)=>(ObjectiveStage::Paused,"The in-flight step failed after Stop was requested; no further work was started."),
        _=>(ObjectiveStage::Paused,"Stop was requested, but no terminal cancellation was confirmed; existing edits are preserved."),
    }
}
pub(super) fn latest_objective_run(o:&Objective)->Option<protocol::action_history::Run>{
    protocol::action_history::read_runs(&protocol::desk::root()?).ok()?.into_iter().rev().find(|r|r.proposal_id==o.id&&r.workspace==o.workspace).filter(|r| !(o.previous_session.as_deref()==Some(&r.session)&&o.previous_turn==Some(r.turn)) && match o.stage {ObjectiveStage::Advancing=>r.action==protocol::desk::DispatchAction::Verify,ObjectiveStage::Planning=>r.action==protocol::desk::DispatchAction::Complete&&r.discovery_mode.is_some(),ObjectiveStage::Implementing=>r.action==protocol::desk::DispatchAction::Complete&&r.discovery_mode.is_none(),ObjectiveStage::Recovering=>r.action==protocol::desk::DispatchAction::Task&&r.discovery_mode.is_none(),_=>false})
}
fn plan_objective(state:&mut WorkspaceRuntime,previous:Option<&protocol::action_history::Run>)->bool{
    let Some(o)=state.auto.objective.as_ref() else{return false};
    let root=Path::new(&o.workspace);
    let Some(basis)=DiscoveryBasis::capture(root)else{return false;};
    if previous.is_none() && basis!=o.basis{return false;}
    let Some(handle)=state.agent.as_ref()else{return false;};
    let direction=basis.direction.authoritative.as_deref().or(basis.direction.legacy.as_deref()).unwrap_or("");
    let verification_plan=||{(protocol::planning::Mode::Verification,format!("Plan the local verification check for the agreed project. Inspect Direction and actual source read-only. Return propose_verification with one exact command and a plain purpose matching the agreed criteria. The harness already creates the exact disposable source snapshot, starts the command with its working directory at the copied project root, and discards outputs. Specify only the ordinary check command from that working directory; do not copy the live project or create your own snapshot. The check has no external writes or network. Declare each temporary output path and whether file or directory. If broader account access is genuinely required, set requires_trusted=true so the human can decide; if a product choice is unresolved, use ask_choices. Do not implement anything yet.\nDirection:\n{direction}"))};
    let (mode,prompt)=match protocol::milestones::state(direction){
        protocol::milestones::State::Unstructured=>(protocol::planning::Mode::Roadmap,build::roadmap_prompt(direction)),
        protocol::milestones::State::Ready(_)=>{
            if protocol::task_scope::verify_spec(direction).is_some(){(protocol::planning::Mode::Work,build::work_prompt(protocol::desk::DispatchAction::Complete,active_milestone_summary(state).as_deref()))}
            else if matches!(protocol::milestones::named_section_bounds(direction,"## Verify Command"),Ok(None)){
                verification_plan()
            }else{stop_objective(state,ObjectiveStage::Paused,"The existing verification section needs repair; it was not overwritten.");return true;}
        },
        protocol::milestones::State::Exhausted(_)=>{let initial=previous.is_none();if !initial{state.auto.objective.as_mut().unwrap().basis=basis.clone();}stop_objective(state,if initial{ObjectiveStage::Paused}else{ObjectiveStage::Completed},if initial{"The existing roadmap is already completed; agree on a new objective or milestone before expanding scope."}else{"All agreed milestones are marked done after verified work and model-reviewed readiness."});return true;},
        protocol::milestones::State::Invalid=>{stop_objective(state,ObjectiveStage::Paused,"Direction is invalid. Repair it before continuing.");return true;},
    };
    let prior=previous.map_or(String::new(),|run|{
        if run.verified_commit(){format!("\nHost evidence from the immediately preceding task: {}. Saved verification passed and exact committed revision {} was confirmed. Assess remaining {} against actual source; don't repeat completed work.",o.detail,run.commit.as_deref().unwrap_or_default(),if o.bounded_outcome{"requested outcome criteria"}else{"milestone criteria"})}
        else if run.action==protocol::desk::DispatchAction::Verify&&run.check.as_ref().is_some_and(|c|c.passed==Some(true)){String::from("\nHost evidence: the preceding saved verification passed and the prior milestone advancement was confirmed. Work toward the currently active milestone.")}
        else{String::new()}
    });
    let prompt=format!("User-started objective: {}{prior}\n{prompt}",o.goal);
    let o=state.auto.objective.as_mut().unwrap();
    o.basis=basis;o.stage=ObjectiveStage::Planning;o.detail="Discovering the next verified step".into();
    o.previous_session=previous.map(|r|r.session.clone());o.previous_turn=previous.map(|r|r.turn);
    if !objective_checkpoint(o){return false;}
    state.auto.phase=o.detail.clone();
    let queued=handle.start_linked_planning(&o.id,protocol::desk::DispatchAction::Complete,&prompt,mode);
    state.dispatch_pending=queued;queued
}
fn pinned_initial_basis(root:&Path,expected_direction:Option<&str>,expected_revision:Option<&protocol::revision::Revision>)->Option<DiscoveryBasis>{
    DiscoveryBasis::capture(root).filter(|basis|basis.direction.authoritative.as_deref()==expected_direction&&Some(&basis.revision)==expected_revision&&(basis.direction.authoritative.is_some()||basis.direction.legacy.is_none()))
}
#[test]
fn initial_outcome_does_not_rebase_accepted_revision(){
    let root=std::env::temp_dir().join(format!("objective-basis-{}-{}",std::process::id(),protocol::evidence::timestamp()));
    std::fs::create_dir(&root).unwrap();
    assert!(std::process::Command::new("git").args(["init","-q"]).current_dir(&root).status().unwrap().success());
    std::fs::write(root.join("source.txt"),"original").unwrap();
    let before=DiscoveryBasis::capture(&root).unwrap();
    assert!(pinned_initial_basis(&root,before.direction.authoritative.as_deref(),Some(&before.revision)).is_some());
    std::fs::write(root.join("source.txt"),"external edit").unwrap();
    assert!(pinned_initial_basis(&root,before.direction.authoritative.as_deref(),Some(&before.revision)).is_none());
    std::fs::remove_dir_all(root).unwrap();
}
#[allow(clippy::too_many_arguments)]
pub(super) fn begin_objective(state:&mut WorkspaceRuntime,id:&str,goal:&str,editable_paths:Vec<String>,bounded_outcome:bool,expected_direction:Option<&str>,expected_revision:Option<&protocol::revision::Revision>,resume:Option<&crate::desk_lifecycle::ResumeCandidate>)->bool{
    let Some(root)=state.workspace.as_ref()else{return false};
    if protocol::desk::root().is_none_or(|desk|protocol::action_history::read_objectives(&desk).map_or(true,|items|items.iter().any(|o|o.stage.active()&&Path::new(&o.workspace)==root)))||(resume.is_none()&&protocol::recovery::has_unresolved(root))||(!editable_paths.is_empty()&&protocol::task_scope::validate_paths(root,&editable_paths).is_err()){return false;}
    let Some(basis)=pinned_initial_basis(root,expected_direction,expected_revision)else{return false};
    state.auto=AutoState{active:true,step:1,foreground:true,desk_id:Some(id.into()),objective:Some(Objective{id:id.into(),workspace:root.to_string_lossy().into_owned(),goal:goal.into(),bounded_outcome,queued_after:None,editable_paths,basis,stage:ObjectiveStage::Planning,step:1,detail:"Starting project objective".into(),previous_turn:None,previous_session:None,verified_milestone:None,seen_work:vec![],stop_requested:false}),..Default::default()};
    if let Some(resume)=resume {
        let Some(o)=state.auto.objective.as_mut()else{return false;};
        let guard=protocol::desk::DirectTaskGuard{workspace:o.workspace.clone(),direction:o.basis.direction.authoritative.clone(),revision:o.basis.revision.clone(),named_paths:o.editable_paths.clone()};
        o.stage=ObjectiveStage::Recovering;o.detail="Continuing exact preserved work with your new request".into();
        let task_goal=format!("Previous interrupted objective (context; do not repeat completed steps): {}\nCurrent user-requested outcome or amendment (takes precedence on explicit changes): {goal}\nInspect existing partial work and continue only the authorized outcome and paths.",resume.prior_goal);
        let queued=o.basis.current(root)&&objective_checkpoint(o)&&state.agent.as_ref().is_some_and(|h|h.resume_desk_task(id,&resume.pending_session,&resume.task_id,"Continued requested outcome",&task_goal,guard));
        if !queued{stop_objective(state,ObjectiveStage::Paused,"Could not resume the exact preserved work; nothing new was started.");return false;}
        state.dispatch_pending=true;
    }else if bounded_outcome {
        let Some(o)=state.auto.objective.as_mut()else{return false;};
        let direction=o.basis.direction.authoritative.as_deref().or(o.basis.direction.legacy.as_deref()).unwrap_or("");
        if protocol::task_scope::verify_spec(direction).is_none()&&!matches!(protocol::milestones::named_section_bounds(direction,"## Verify Command"),Ok(None)){
            stop_objective(state,ObjectiveStage::Paused,"Existing verification is malformed; no code edits started.");return false;
        }
        let guard=protocol::desk::DirectTaskGuard{workspace:o.workspace.clone(),direction:o.basis.direction.authoritative.clone(),revision:o.basis.revision.clone(),named_paths:o.editable_paths.clone()};
        o.stage=ObjectiveStage::Implementing;o.detail="Working on the requested outcome".into();
        let queued=o.basis.current(root)&&objective_checkpoint(o)&&state.agent.as_ref().is_some_and(|h|h.run_desk_task(id,protocol::desk::DispatchAction::Complete,"Requested outcome",goal,protocol::desk::TaskAuthority::Foreground{guard}));
        if !queued{stop_objective(state,ObjectiveStage::Paused,"Could not queue the exact scoped task.");return false;}
        state.dispatch_pending=true;
    }else if !plan_objective(state,None){stop_objective(state,ObjectiveStage::Paused,"Worker or journal unavailable.");return false;}
    true
}
pub(super) fn advance_objective(state:&mut WorkspaceRuntime){
    let Some(o)=state.auto.objective.clone()else{return;};
    let Some(run)=latest_objective_run(&o).filter(|r|r.phase==RunPhase::Finished)else{stop_objective(state,ObjectiveStage::Paused,"Previous step has no confirmed successful terminal result.");return;};
    let root=Path::new(&o.workspace);
    let Some(handle)=state.agent.clone()else{stop_objective(state,ObjectiveStage::Paused,"Worker unavailable.");return;};
    if protocol::recovery::has_unresolved(root){
        // An intentional non-commit is a valid delivery of verified owned edits.
        // A whole roadmap still pauses before its next milestone; a bounded
        // outcome is complete at this exact tested revision.
        if matches!(o.stage,ObjectiveStage::Implementing|ObjectiveStage::Recovering){
            let exact=protocol::recovery::sole_pending(root).ok().flatten().is_some_and(|(_,pending)|{
                pending.task_id.as_deref()==Some(&o.id)&&pending.verified_uncommitted.is_some()
                    &&pending.verified_uncommitted.as_ref()==run.check.as_ref().filter(|c|c.passed==Some(true)).and_then(|c|c.revision.as_ref())
                    &&pending.verified_uncommitted.as_ref()==protocol::revision::capture(root).as_ref()
                    &&pending.direction.as_ref()==Some(&o.basis.direction)&&pending.ownership.as_ref().is_some_and(|m|m.conflict.is_none()&&!m.owned.is_empty())
            });
            if exact{
                if let Some(obj)=state.auto.objective.as_mut(){if let Some(basis)=DiscoveryBasis::capture(root){obj.basis=basis;}}
                stop_objective(state,if o.bounded_outcome{ObjectiveStage::Completed}else{ObjectiveStage::Paused},
                    if o.bounded_outcome{"Requested outcome implemented; actual local verification passed. Changes retained uncommitted because auto-commit is disabled."}else{"Actual local verification passed; changes retained uncommitted because auto-commit is disabled. Roadmap paused before next milestone."});
                return;
            }
        }
        // Retry only this same objective's retained, verified outputs. Never
        // reinterpret unrelated or legacy dirty bytes as agent-owned.
        if o.stage==ObjectiveStage::Implementing&&o.basis.direction.authoritative.as_deref().and_then(protocol::task_scope::verify_spec).is_some()&&run.commit_error.is_some()&&run.check.as_ref().is_some_and(|c|c.passed==Some(true)) {
            let pending=protocol::recovery::sole_pending(root).ok().flatten();
            let exact=pending.as_ref().is_some_and(|(_,p)|p.task_id.as_deref()==Some(&o.id)&&p.direction.as_ref()==Some(&o.basis.direction)&&p.ownership.as_ref().is_some_and(|m|m.conflict.is_none()&&!m.owned.is_empty())&&matches!(&p.authority,Some(protocol::desk::TaskAuthority::Foreground{guard}) if guard.workspace==o.workspace&&guard.named_paths==o.editable_paths&&guard.revision==o.basis.revision));
            if exact {
                if let Some(basis)=DiscoveryBasis::capture(root).filter(|b|run.check.as_ref().and_then(|c|c.revision.as_ref())==Some(&b.revision)&&b.direction==o.basis.direction){
                    let obj=state.auto.objective.as_mut().unwrap();obj.stage=ObjectiveStage::Recovering;obj.previous_session=Some(run.session.clone());obj.previous_turn=Some(run.turn);obj.basis=basis.clone();obj.detail="Reverifying and finalizing the retained task once".into();
                    if objective_checkpoint(obj)&&handle.resume_verified_task(&o.id,&pending.as_ref().unwrap().0,&o.id,basis){state.dispatch_pending=true;return;}
                }
            }
        }
        let reason=if run.commit_error.is_some(){"Verification may have passed, but commit was blocked by changes without safely recoverable ownership. Existing edits are preserved for review."}else{"Existing edits need recovery review before continuing."};
        stop_objective(state,ObjectiveStage::Paused,reason);return;
    }
    if matches!(o.stage,ObjectiveStage::Implementing|ObjectiveStage::Recovering) {
        if o.bounded_outcome {
            let current=DiscoveryBasis::capture(root);
            let exact_direction=current.as_ref().is_some_and(|b|b.direction==o.basis.direction);
            let committed=run.verified_commit()&&exact_direction&&current.as_ref().map(|b|&b.revision)==run.check.as_ref().and_then(|c|c.committed_revision.as_ref());
            let no_change=run.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.revision.as_ref()==Some(&o.basis.revision))&&current.as_ref()==Some(&o.basis)
                &&session::session_events(root,&run.session).is_some_and(|events|events.iter().any(|e|matches!(e,Event::ToolResult{turn_id,name,output,..}if *turn_id==run.turn&&matches!(name.as_str(),"read"|"grep")&&!output.starts_with("error:")&&!output.trim().is_empty())));
            if committed||no_change {
                if let Some(obj)=state.auto.objective.as_mut(){obj.basis=current.unwrap();if committed{obj.step+=1;}}
                stop_objective(state,ObjectiveStage::Completed,if committed{"Requested outcome implemented; actual local verification passed and changes committed."}else{"Reviewed existing work; actual local verification passed without changes."});
            }else{stop_objective(state,ObjectiveStage::Paused,"No exact verified committed progress; existing work is preserved.");}
            return;
        }
        if !run.verified_commit()||run.check.as_ref().and_then(|c|c.committed_revision.as_ref())!=protocol::revision::capture(root).as_ref()||protocol::direction::snapshot(root).ok().as_ref()!=Some(&o.basis.direction){stop_objective(state,ObjectiveStage::Paused,"No exact verified committed progress; existing work is preserved.");return;}
        if let Some(obj)=state.auto.objective.as_mut(){obj.step+=1;obj.verified_milestone=o.basis.direction.authoritative.as_deref().and_then(|d|protocol::milestones::state(d).active().map(|m|m.number));}
        if !plan_objective(state,Some(&run)){stop_objective(state,ObjectiveStage::Paused,"Could not queue next step.");}
        return;
    }
    if o.stage==ObjectiveStage::Advancing{
        let expected=o.basis.direction.authoritative.as_deref().and_then(protocol::milestones::advance);
        let changed=run.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.revision.as_ref()==Some(&o.basis.revision))&&expected.is_some()&&protocol::direction::read_authoritative(root).ok().flatten()==expected;
        if !changed{stop_objective(state,ObjectiveStage::Paused,"Milestone verification or advance was not confirmed.");return;}
        if let Some(obj)=state.auto.objective.as_mut(){obj.verified_milestone=None;obj.seen_work.clear();}
        if !plan_objective(state,Some(&run)){stop_objective(state,ObjectiveStage::Paused,"Could not queue next milestone.");}
        return;
    }
    if !o.basis.current(root)||run.discovery_basis.as_ref()!=Some(&o.basis){stop_objective(state,ObjectiveStage::Paused,"Workspace changed during discovery; review before continuing.");return;}
    let result=state.auto.pending_result.take().filter(|(turn,_)|*turn==run.turn).map(|(_,r)|r).or_else(||session::session_events(root,&run.session)?.into_iter().rev().find_map(|e|match e{Event::PlanningResult{turn_id,result} if turn_id==run.turn=>Some(result),_=>None}));
    match result{
        Some(protocol::planning::Result::Roadmap{draft})=>{
            let Some(section)=draft.render()else{stop_objective(state,ObjectiveStage::Paused,"Roadmap was invalid.");return;};
            if let Err(error)=desk_lifecycle::save_roadmap(root,&o.basis,&section){stop_objective(state,ObjectiveStage::Paused,&error);return;}
            if !plan_objective(state,Some(&run)){stop_objective(state,ObjectiveStage::Paused,"Could not queue next step.");}
        }
        Some(protocol::planning::Result::Verification{command,purpose:_,scratch_outputs,requires_trusted})=>{
            if requires_trusted{stop_objective(state,ObjectiveStage::Paused,"The proposed check needs broader access. Your decision is needed before it can use normal-account permissions.");return;}
            let old=o.basis.direction.authoritative.as_deref().or(o.basis.direction.legacy.as_deref()).unwrap_or("");
            let Some(content)=protocol::task_scope::append_sandboxed_verify(old,&command,&scratch_outputs)else{stop_objective(state,ObjectiveStage::Paused,"A valid local check could not be saved safely; existing Direction was preserved.");return;};
            if protocol::direction::write_snapshot(root,&o.basis.direction,&content).is_err(){stop_objective(state,ObjectiveStage::Paused,"Direction changed before the local check could be saved.");return;}
            if !plan_objective(state,Some(&run)){stop_objective(state,ObjectiveStage::Paused,"Could not queue implementation after saving the local check.");}
        }
        Some(protocol::planning::Result::Work{title,description})=>{
            let key=description.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            if o.seen_work.contains(&key)||o.seen_work.len()>=32{stop_objective(state,ObjectiveStage::Paused,"Repeated work or a long-running milestone needs a fresh progress review.");return;}
            let Some(direction)=o.basis.direction.authoritative.clone()else{stop_objective(state,ObjectiveStage::Paused,"No authoritative Direction.");return;};
            if protocol::task_scope::verify_command(&direction).is_none(){stop_objective(state,ObjectiveStage::Paused,"A trusted saved Verify command is needed before implementation.");return;}
            let guard=protocol::desk::DirectTaskGuard{workspace:o.workspace.clone(),direction:Some(direction),revision:o.basis.revision.clone(),named_paths:o.editable_paths.clone()};
            let obj=state.auto.objective.as_mut().unwrap();obj.seen_work.push(key);obj.stage=ObjectiveStage::Implementing;obj.previous_session=Some(run.session);obj.previous_turn=Some(run.turn);obj.detail=title.clone();
            if !objective_checkpoint(obj)||!handle.run_desk_task(&o.id,protocol::desk::DispatchAction::Complete,&title,&format!("Original user-requested outcome and constraints: {}\nCurrent implementation step: {description}",o.goal),protocol::desk::TaskAuthority::Foreground{guard}){stop_objective(state,ObjectiveStage::Paused,"Could not queue scoped implementation.");return;}
            state.dispatch_pending=true;
        }
        Some(protocol::planning::Result::Advance{..})=>{
            let number=o.basis.direction.authoritative.as_deref().and_then(|d|protocol::milestones::state(d).active().map(|m|m.number));
            if number.is_none()||o.verified_milestone!=number{stop_objective(state,ObjectiveStage::Paused,"The model believes this existing milestone is complete. No implementation was needed; review its acceptance evidence before moving on.");return;}
            let obj=state.auto.objective.as_mut().unwrap();obj.stage=ObjectiveStage::Advancing;obj.previous_session=Some(run.session);obj.previous_turn=Some(run.turn);obj.detail="Verifying the milestone before advancing".into();
            if !objective_checkpoint(obj)||!handle.run_verification(&o.id,o.basis,true){stop_objective(state,ObjectiveStage::Paused,"Could not queue milestone verification.");return;}
            state.dispatch_pending=true;
        }
        Some(protocol::planning::Result::Choice{..})=>stop_objective(state,ObjectiveStage::Paused,"A product decision needs your input."),
        _=>stop_objective(state,ObjectiveStage::Paused,"No justified next step was found."),
    }
}

pub(super) fn continue_objective(state:&mut WorkspaceRuntime,mut objective:Objective,id:&str,run:&protocol::action_history::Run,prompt:&str,mode:protocol::planning::Mode)->bool{
    let Some(handle)=state.agent.clone()else{return false;};
    let Some(basis)=run.discovery_basis.clone()else{return false;};
    if !basis.current(Path::new(&objective.workspace)){return false;}
    objective.id=id.into();objective.stop_requested=false;objective.basis=basis;objective.stage=ObjectiveStage::Planning;objective.previous_session=None;objective.previous_turn=None;objective.detail="Continuing selected product decisions".into();
    if !objective_checkpoint(&objective){return false;}
    state.auto=AutoState{active:true,foreground:true,desk_id:Some(id.into()),objective:Some(objective.clone()),phase:objective.detail,..Default::default()};
    state.dispatch_pending=handle.start_linked_planning(id,protocol::desk::DispatchAction::Complete,&format!("User-started objective: {}\n{prompt}",objective.goal),mode);
    if !state.dispatch_pending{stop_objective(state,ObjectiveStage::Paused,"Could not continue the selected choices.");}
    state.dispatch_pending
}

pub(super) fn continue_advance_objective(state:&mut WorkspaceRuntime,mut objective:Objective,id:&str,basis:DiscoveryBasis)->bool{
    let Some(handle)=state.agent.clone()else{return false;};
    if !basis.current(Path::new(&objective.workspace)){return false;}
    objective.id=id.into();objective.stop_requested=false;objective.basis=basis.clone();objective.stage=ObjectiveStage::Advancing;objective.previous_session=None;objective.previous_turn=None;objective.detail="Verifying the accepted milestone before continuing the project".into();
    if !objective_checkpoint(&objective){return false;}
    state.auto=AutoState{active:true,foreground:true,desk_id:Some(id.into()),objective:Some(objective.clone()),phase:objective.detail,..Default::default()};
    state.dispatch_pending=handle.run_verification(id,basis,true);
    if !state.dispatch_pending{stop_objective(state,ObjectiveStage::Paused,"Could not verify the accepted milestone.");}
    state.dispatch_pending
}

pub(super) fn continue_after_saved_check(state:&mut WorkspaceRuntime,mut objective:Objective,id:&str,basis:DiscoveryBasis)->bool{
    objective.basis=basis;
    objective.id=id.into();objective.stop_requested=false;objective.previous_session=None;objective.previous_turn=None;objective.stage=ObjectiveStage::Planning;
    state.auto=AutoState{active:true,foreground:true,desk_id:Some(id.into()),objective:Some(objective),phase:"Continuing with the agreed check".into(),..Default::default()};
    if !plan_objective(state,None){stop_objective(state,ObjectiveStage::Paused,"Could not continue after saving the agreed check.");return false;}
    state.auto.active
}

#[test]
fn stop_requested_terminal_is_classified_by_worker_fact_not_request_timing(){
    let revision=protocol::revision::Revision{head:"h".into(),fingerprint:"f".into(),branch:None,content_fingerprint:None};
    let basis=DiscoveryBasis{revision:revision.clone(),direction:protocol::direction::Snapshot{authoritative:None,legacy:None}};
    let mut objective=Objective{id:"job".into(),workspace:"/fixture".into(),goal:"Finish".into(),bounded_outcome:true,queued_after:None,editable_paths:vec![],basis,stage:ObjectiveStage::Implementing,step:1,detail:"Stop requested".into(),previous_turn:None,previous_session:None,verified_milestone:None,seen_work:vec![],stop_requested:true};
    let mut run=protocol::action_history::Run{proposal_id:"job".into(),workspace:"/fixture".into(),session:"worker".into(),turn:1,action:protocol::desk::DispatchAction::Complete,phase:RunPhase::Cancelled,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    assert_eq!(stop_disposition(&objective,Some(&run),Some(&revision)).0,ObjectiveStage::Cancelled);
    run.phase=RunPhase::Finished;run.commit=Some("h".into());run.check=Some(protocol::action_history::Check{command:Some("check".into()),passed:Some(true),revision:Some(revision.clone()),committed_revision:Some(revision.clone())});
    let (stage,detail)=stop_disposition(&objective,Some(&run),Some(&revision));
    assert_eq!(stage,ObjectiveStage::Completed);assert!(detail.contains("completed before Stop"));
    objective.bounded_outcome=false;
    assert_eq!(stop_disposition(&objective,Some(&run),Some(&revision)).0,ObjectiveStage::Cancelled);
    run.phase=RunPhase::Interrupted;
    assert_eq!(stop_disposition(&objective,Some(&run),Some(&revision)).0,ObjectiveStage::Paused);
}
