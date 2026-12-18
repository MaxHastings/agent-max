use super::*;
use protocol::{
    desk::{DispatchAction, Proposal},
    desk_policy::{self, DispatchReceipt, Policy, ReviewState},
    evidence::Observation,
};

#[derive(Debug)]
pub(super) enum ForegroundEffect{
    Proposal(Box<Proposal>),
    Stop(protocol::desk::ActiveWork),
}
#[derive(Debug)]
pub(super) struct ForegroundRequest{
    pub turn_id:u64,
    pub id:String,
    pub user_request:String,
    pub semantic:bool,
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
fn option_key(label:&str)->Option<char>{
    let mut words=label.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("option"){return None;}
    let key=words.next()?.trim_end_matches([':',')','.']);
    let mut chars=key.chars();
    let ch=chars.next()?;
    (chars.next().is_none()&&ch.is_ascii_alphabetic()).then(||ch.to_ascii_uppercase())
}

fn exact_build_answers(forks:&[decision::DecisionFork],prompt:&str)->Option<Vec<(String,String)>>{
    if forks.is_empty(){return None;}
    let answers:Vec<_>=if forks.len()==1{vec![prompt]}
        else if prompt.contains(';'){prompt.split(';').collect()}
        else if prompt.contains(','){prompt.split(',').collect()}
        else{prompt.split_whitespace().collect()};
    if answers.len()!=forks.len(){return None;}
    forks.iter().zip(answers).enumerate().map(|(index,(fork,answer))|{
        let answer=answer.trim().trim_end_matches(['.','!']);
        let plain=|s:&str|if s.len()==1 {s.chars().next().filter(|c|c.is_ascii_alphabetic()).map(|c|c.to_ascii_uppercase())}
            else if s.split_whitespace().count()==2{option_key(s)}else{None};
        let lower=answer.to_ascii_lowercase();
        let ordinal=["first","second","third","fourth"].get(index).copied().unwrap_or_default();
        let number=(index+1).to_string();
        let short=plain(answer).or_else(||{
            let (key,order)=lower.split_once(" for ")?;
            (order==ordinal||order==number).then(||plain(key)).flatten()
        }).or_else(||answer.strip_prefix(&number).and_then(plain));
        let options:Vec<_>=fork.options.iter().filter(|o|o.label.eq_ignore_ascii_case(answer)
            || short.is_some_and(|key|option_key(&o.label)==Some(key))).collect();
        (options.len()==1).then(||(fork.question.clone(),options[0].label.clone()))
    }).collect()
}

fn linked_build_choice(root:&Path,desk_session:&str,prompt:&str)->Option<(protocol::action_history::Run,Vec<(String,String)>)>{
    let events=session::session_events(root,desk_session)?;
    let mut outcomes=events.iter().rev().take_while(|e|!matches!(e,Event::TurnStarted{..})).filter_map(|e|if let Event::DeskJobOutcome{proposal_id,..}=e{Some(proposal_id)}else{None});
    let id=outcomes.next()?;
    if outcomes.next().is_some(){return None;}
    let run=protocol::action_history::runs(root).into_iter().rev().find(|r|r.proposal_id==*id && r.action==DispatchAction::Build && r.phase=="finished")?;
    let findings=session::session_events(Path::new(&run.workspace),&run.session)?.iter().filter_map(|e|if let Event::AssistantDelta{turn_id,text}=e{(*turn_id==run.turn).then_some(text.as_str())}else{None}).collect::<String>();
    let forks=decision::parse_decisions(&findings);
    let answers=exact_build_answers(&forks,prompt)?;
    Some((run,answers))
}

fn route_build_choice(delegate:&AppDelegate,root:&Path,desk_session:&str,agent:&agent::Agent,prompt:&str,choice:(protocol::action_history::Run,Vec<(String,String)>))->bool{
    let (run,answers)=choice;
    let selected=answers.iter().map(|(_,answer)|answer.as_str()).collect::<Vec<_>>().join(", ");
    let target=PathBuf::from(&run.workspace);
    let id=format!("direct-{}-{}",std::process::id(),protocol::evidence::timestamp());
    let choice=build::bootstrap_followup(&answers);
    let proposal=Proposal::Dispatch{workspace:run.workspace.clone(),action:DispatchAction::Build,prompt:Some(format!("Answered linked discovery: {selected}")),expected_direction:None,expected_revision:None};
    let decision=|outcome:String|protocol::action_history::Decision{proposal_id:id.clone(),workspace:run.workspace.clone(),session:desk_session.into(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true};
    let queued=desk_runtime(delegate,&target,|runtime|{
        if busy(runtime)||runtime.active_session.as_deref()!=Some(run.session.as_str()) || runtime.bootstrap.as_ref().is_none_or(|b|b.answered || protocol::direction::snapshot(&target).ok().as_ref()!=Some(&b.expected)){
            return false;
        }
        let valid=active_decision(runtime).is_some_and(|(_,forks)|forks.len()==answers.len()&&forks.iter().zip(&answers).all(|(fork,(question,answer))|fork.question==*question&&fork.options.iter().any(|o|o.label==*answer)));
        if !valid || protocol::action_history::record_decision(root,&decision("User answered the linked Build decision; continuation not yet confirmed.".into())).is_err(){return false;}
        let sent=runtime.agent.as_ref().is_some_and(|h|h.start_desk_discovery(&id,DispatchAction::Build,&choice));
        if sent{runtime.bootstrap.as_mut().unwrap().answered=true;runtime.dismissed_decision_row=Some(runtime.transcript.rows().len());runtime.dispatch_pending=true;}
        sent
    }).unwrap_or(false);
    if !queued{return false;}
    let outcome=format!("Dispatched Build to {}: drafting the roadmap with your {selected} choice(s).",target.file_name().unwrap_or_default().to_string_lossy());
    let _=protocol::action_history::record_decision(root,&decision(outcome.clone()));
    delegate.ivars().state.borrow_mut().dispatch_pending=agent.record_desk_direct(prompt,&id,proposal,outcome);
    true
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

pub(super) fn direct_request(delegate: &AppDelegate, prompt: &str) -> bool {
    let ivars = delegate.ivars();
    let state = ivars.state.borrow();
    let (Some(root), Some(session), Some(agent)) = (
        state.workspace.clone(),
        state.active_session.clone(),
        state.agent.clone(),
    ) else {
        return false;
    };
    if !protocol::desk::is_desk(&root) || busy(&state) {
        return false;
    }
    let known = protocol::desk::known_workspaces();
    if let Some(choice)=linked_build_choice(&root,&session,prompt){
        drop(state);
        if route_build_choice(delegate,&root,&session,&agent,prompt,choice){return true;}
        let mut state=ivars.state.borrow_mut();
        state.dispatch_pending=agent.record_desk_receipt(prompt,"That choice belongs to the earlier Build. Its worker or project Direction changed; run a fresh Build against the current state before accepting a roadmap.".into());
        return true;
    }
    if let Some(target)=protocol::desk::direct_stop(prompt,&known) {
        drop(state);
        let message=stop_workspace(delegate,&root,&target);
        let mut state=ivars.state.borrow_mut();
        state.dispatch_pending=agent.record_desk_receipt(prompt,message);
        if !state.dispatch_pending {state.status=Some("Desk worker unavailable; inspect workspace status.".into());}
        return true;
    }
    let followup = if protocol::desk::is_direction_followup(prompt) {
        // Only the immediately preceding conversation action can supply authority.
        let rows = state.transcript.rows();
        let last_prompt = rows.iter().rposition(|row| matches!(row, transcript::Row::Prompt(_)));
        // Approval receipts can be their own short turn; the last proposal must
        // still be an actual dispatched Task in the same conversation.
        let last = rows.iter().rposition(|row| matches!(row, transcript::Row::DeskProposal { .. }));
        last.and_then(|i| {
            let transcript::Row::DeskProposal { proposal, outcome: Some(outcome), .. } = &rows[i] else {return None;};
            if !outcome.starts_with("Dispatched Task") {return None;}
            if last_prompt.is_some_and(|p| p > i && !matches!(&rows[p], transcript::Row::Prompt(s) if s == "yes" || s == "go ahead" || s == "do it" || s == "Approved.")) {
                return None;
            }
            protocol::desk::direction_for_task(proposal)
        })
    } else { None };
    let Some(proposal) = followup.or_else(|| protocol::desk::direct_task(prompt, &known))
        .or_else(|| protocol::desk::direct_read_only(prompt, &known))
    else {
        return false;
    };
    drop(state);
    let Ok(target) = proposal.target() else {
        return false;
    };
    let id = format!(
        "direct-{}-{}",
        std::process::id(),
        protocol::evidence::timestamp()
    );
    let record = |outcome: String| protocol::action_history::Decision {
        proposal_id: id.clone(),
        workspace: proposal.workspace().into(),
        session: session.clone(),
        proposal: proposal.clone(),
        outcome,
        at: protocol::evidence::now(),
        notify:true,
    };
    let queue = matches!(proposal, Proposal::Direction { .. })
        && (target_busy(delegate, &target) || protocol::recovery::has_unresolved(&target));
    let outcome = if queue {
        protocol::desk::QUEUED_DIRECTION.into()
    } else if target_busy(delegate, &target) {
        "Workspace is already busy; no second action was started.".into()
    } else if protocol::action_history::record_decision(
        &root,
        &record("Direct user request authorized this exact action; dispatch not confirmed".into()),
    )
    .is_ok()
    {
        execute(delegate, proposal.clone(), &target, &id, None)
    } else {
        "Could not record the direct request; no review was started.".into()
    };
    let outcome = match protocol::action_history::record_decision(&root, &record(outcome.clone())) {
        Ok(()) => outcome,
        Err(error) if queue => format!("Could not queue Direction: {error}"),
        Err(error) => format!("{outcome}; receipt could not be recorded: {error}"),
    };
    let mut state = ivars.state.borrow_mut();
    state.dispatch_pending = agent.record_desk_direct(prompt, &id, proposal, outcome);
    if !state.dispatch_pending {
        state.status = Some("Desk worker unavailable; inspect the action history.".into());
    }
    true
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
pub(super) fn execute(
    delegate: &AppDelegate,
    proposal: Proposal,
    target: &Path,
    id: &str,
    scope: Option<protocol::task_scope::Scope>,
) -> String {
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
    let direct_guard=if id.starts_with("direct-"){protocol::desk::DirectTaskGuard::from_proposal(&proposal)}else{None};
    if id.starts_with("direct-")&&matches!(proposal,Proposal::Dispatch{action:DispatchAction::Task,..})&&direct_guard.is_none(){return "Direct task state unavailable; no edit started.".into();}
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
                let outcome = execute(delegate, request, &target, id, None);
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
                            h.run_desk_task(id, action, "Desk task", p, scope.clone(), direct_guard.clone())
                        })
                    }),
                    DispatchAction::Auto => begin_auto_linked(runtime, Some(id), scope),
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
        let outcome = execute(delegate, proposal.clone(), &target, &id, scope);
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
                        None,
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
        let hint=if forks.len()>1&&forks.iter().all(|f|f.options.iter().all(|o|option_key(&o.label).is_some())){" You can answer with the option letters in order."}else{""};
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
        let choice=!decision::parse_decisions(&findings).is_empty();
        let stage=if run.action==DispatchAction::Auto{format!("workflow stopped after {} verified step(s); last worker turn {}",verified.len(),run.phase)}
            else if matches!(run.action,DispatchAction::Build|DispatchAction::Maintain){format!("discovery {}",run.phase)}
            else{run.phase.clone()};
        let model_receipt=format!("{}: {} {}. Last turn check {:?}; verified commit {:?}. {}",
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

/// Consume a foreground model interpretation only after the actual human turn
/// completes. The model does not execute side effects and its statement is not
/// a receipt. Require exact last human request and a uniquely grounded target.
fn grounded_target(root:&Path,session:&str,request:&str,workspace:&str,semantic:bool)->bool{
    let text=request.to_ascii_lowercase();
    let named:Vec<_>=protocol::desk::known_workspaces().into_iter().filter(|p|p.file_name().and_then(|n|n.to_str()).is_some_and(|n|{
        let n=n.to_ascii_lowercase();
        text.match_indices(&n).any(|(i,_)| {
            let left=text[..i].chars().next_back().is_none_or(|c|!c.is_alphanumeric());
            let right=text[i+n.len()..].chars().next().is_none_or(|c|!c.is_alphanumeric());
            left&&right
        })
    })).collect();
    let known=protocol::desk::known_workspaces();
    let target=Path::new(workspace);
    let basename=target.file_name().and_then(|n|n.to_str()).unwrap_or_default();
    if known.iter().filter(|p|p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.eq_ignore_ascii_case(basename))).count()>1 {
        // The model's semantic verdict cannot distinguish two identical
        // display names. Require one exact full registered path in human text.
        let full:Vec<_>=known.iter().filter(|p|request.contains(p.to_string_lossy().as_ref())).collect();
        return full.len()==1 && full[0].as_path()==target;
    }
    if !named.is_empty(){
        // Independent intent validation can distinguish an explicitly excluded
        // project from the selected one. The selected target must still be a
        // real registered name present in the actual human message.
        return (semantic||named.len()==1)&&named.iter().any(|p|p.as_path()==Path::new(workspace));
    }
    // Elliptical target only from adjacent actual same-thread action receipt,
    // never an unsolicited background outcome or an old unrelated project.
    let mut recent_ids=std::collections::BTreeSet::new();
    let mut user_turns=0;
    for e in session::session_events(root,session).unwrap_or_default().iter().rev(){
        match e {
            Event::TurnStarted{..}=>{user_turns+=1;if user_turns>=2{break;}},
            Event::DeskDecision{proposal_id,outcome} if outcome.starts_with("Dispatched ")||outcome.starts_with("Created and registered ")=>{recent_ids.insert(proposal_id.clone());},
            _=>{}
        }
    }
    let targets:std::collections::BTreeSet<_>=protocol::action_history::decisions(root).into_iter().filter(|d|d.session==session&&recent_ids.contains(&d.proposal_id)).map(|d|d.workspace).collect();
    targets.len()==1 && targets.contains(workspace)
}

fn same_active_work(runtime:&WorkspaceRuntime,active:&protocol::desk::ActiveWork)->bool{
    if let Some(id)=&active.auto_id{runtime.auto.desk_id.as_ref()==Some(id)&&runtime.auto.active}
    else {active.session.is_some()&&active.turn.is_some()&&runtime.active_session==active.session&&runtime.streaming_turn==active.turn}
}

/// Resolve the real host action while the originating Desk worker waits for its
/// exact typed result; no model predicts an effect which has not occurred.
pub(super) fn apply_foreground_action(delegate:&AppDelegate)->bool{
    let Some(root)=protocol::desk::root().and_then(|p|p.canonicalize().ok())else{return false;};
    let pending=desk_runtime(delegate,&root,|r|{
        let request=r.pending_desk_action.take()?;
        let session=r.active_session.clone()?;
        let agent=r.agent.clone()?;
        let last=r.transcript.rows().iter().rev().find_map(|row|if let transcript::Row::Prompt(s)=row{Some(s)}else{None});
        let valid=r.streaming_turn==Some(request.turn_id)&&!r.stop_requested&&r.proactive.is_none()&&last==Some(&request.user_request)&&protocol::desk::host_deadline_ms()<request.deadline_ms;
        Some((session,agent,request,valid))
    }).flatten();
    let Some((session,agent,request,valid))=pending else{return false;};
    let id=request.id;
    let result=if !valid||self_update::blocked(delegate){"No action started: foreground request no longer active or update in progress.".into()}
    else{match request.effect{
        ForegroundEffect::Stop(active)=>{
            let target=PathBuf::from(&active.workspace);
            if !protocol::desk::known_workspaces().contains(&target)||!grounded_target(&root,&session,&request.user_request,&active.workspace,request.semantic){
                "No Stop sent: the intended running workspace is not uniquely grounded.".into()
            }else{
                let same=desk_runtime(delegate,&target,|runtime|same_active_work(runtime,&active)).unwrap_or(false);
                if same {stop_workspace(delegate,&root,&target)}
                else{"No Stop sent: the originally observed work already ended or changed; no replacement task was cancelled.".into()}
            }
        },
        ForegroundEffect::Proposal(proposal)=>{
            let proposal=*proposal;
            if protocol::action_history::decisions(&root).iter().any(|d|d.proposal_id==id){
                "No second action started: this exact request already has a receipt.".into()
            }else{
                let target=proposal.target();
                let grounded=matches!(proposal,Proposal::CreateWorkspace{..})||grounded_target(&root,&session,&request.user_request,proposal.workspace(),request.semantic);
                let record=|outcome:String|protocol::action_history::Decision{proposal_id:id.clone(),workspace:proposal.workspace().into(),session:session.clone(),proposal:proposal.clone(),outcome,at:protocol::evidence::now(),notify:true};
                let outcome=if !grounded{"Not dispatched: please identify the workspace you mean.".into()}
                    else if let Ok(target)=target {
                        if target_busy(delegate,&target) {"Workspace is already busy; no second action was started.".into()}
                        else if protocol::action_history::record_decision(&root,&record("Foreground user request authorized this scoped action; execution not yet confirmed.".into())).is_ok(){
                            execute(delegate,proposal.clone(),&target,&id,None)
                        }else{"Could not record authorization; no action was started.".into()}
                    }else{"Not dispatched: workspace is unavailable.".into()};
                let _=protocol::action_history::record_decision(&root,&record(outcome.clone()));
                outcome
            }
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
    let mut run=protocol::action_history::Run{proposal_id:"dispatch".into(),workspace:target.display().to_string(),session:"worker".into(),turn:1,action:DispatchAction::Task,phase:"started".into(),at:1,check:None,commit:None,workflow_end:None};
    assert!(stoppable_linked_run(vec![run.clone()],target,"worker",1).is_some());
    let started=run.clone();run.phase="finished".into();run.at=2;
    assert!(stoppable_linked_run(vec![started,run],target,"worker",1).is_none());
}

#[test]
fn actual_outcome_separates_discovery_verified_commit_and_blocked_commit(){
    let mut run=protocol::action_history::Run{proposal_id:"p".into(),workspace:"/fixture/Journal".into(),session:"worker".into(),turn:1,action:DispatchAction::Build,phase:"finished".into(),at:1,check:None,commit:None,workflow_end:None};
    let proposal=Event::Proposal{turn_id:1,title:"Choose desktop form".into(),description:"Decide a GUI or CLI.".into()};
    let text=job_message(&run,&[proposal],0);
    assert!(text.contains("waiting for a decision")&&text.contains("no implementation"));
    let forks=decision::parse_decisions("Decision: Stack?\n- Option A — GUI\n- Option B — CLI\nRule: Choose.\nDecision: Storage?\n- Option A — Files\n- Option B — SQLite\nRule: Choose.");
    assert_eq!(exact_build_answers(&forks,"A, B"),Some(vec![("Stack?".into(),"Option A".into()),("Storage?".into(),"Option B".into())]));
    assert!(exact_build_answers(&forks,"A").is_none());
    let forks=decision::parse_decisions("Decision: Stack?\n- Option A: Web (e.g., React) — GUI\n- Option B: CLI — Terminal\nRule: Choose.\nDecision: Storage?\n- Option A: Files — Markdown\n- Option B: SQLite — Database\nRule: Choose.");
    assert_eq!(exact_build_answers(&forks,"A, B"),Some(vec![("Stack?".into(),"Option A: Web (e.g., React)".into()),("Storage?".into(),"Option B: SQLite".into())]));
    assert_eq!(exact_build_answers(&forks,"Option A: Web (e.g., React); Option B: SQLite"),exact_build_answers(&forks,"A, B"));
    assert_eq!(exact_build_answers(&forks,"A for first, B for second"),exact_build_answers(&forks,"A, B"));
    assert_eq!(exact_build_answers(&forks,"1A 2B"),exact_build_answers(&forks,"A, B"));
    assert!(exact_build_answers(&forks,"B for second, A for first").is_none());
    assert!(exact_build_answers(&forks,"Option A but not Web, B").is_none());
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
fn delayed_semantic_stop_cannot_cancel_replacement_worker(){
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
