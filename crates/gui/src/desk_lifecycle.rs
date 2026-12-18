use super::*;
use protocol::{
    desk::{DispatchAction, Proposal},
    desk_policy::{self, DispatchReceipt, Policy, ReviewState},
    evidence::Observation,
};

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
    if was_auto { "Auto paused.".into() } else { "No active work to stop.".into() }
}

fn stoppable_linked_run(runs: Vec<protocol::action_history::Run>, target: &Path, worker_session: &str, turn: u64) -> Option<protocol::action_history::Run> {
    // Do not skip a newer terminal receipt and accidentally revive an older
    // requested/started row whose event is still waiting in the GUI channel.
    runs.into_iter().rev().find(|r|Path::new(&r.workspace)==target&&r.session==worker_session&&r.turn==turn)
        .filter(|r|matches!(r.phase.as_str(),"requested"|"started"))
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
    if let Some(target)=protocol::desk::direct_stop(prompt,&known) {
        drop(state);
        let (outcome,identity,requested)=desk_runtime(delegate,&target,|runtime|{
            let identity=runtime.active_session.clone().zip(runtime.streaming_turn);
            let outcome=request_stop(runtime);
            (outcome,identity,runtime.stop_requested)
        }).unwrap_or_else(||("No active work to stop.".into(),None,false));
        // Update the same durable dispatch receipt if the exact linked run is
        // known. The prior dispatch and Stop remain in the append-only history;
        // the terminal worker event, not this receipt, proves cancellation.
        if let (true,Some((worker_session,turn)))=(requested,identity) {
            if let Some(run)=stoppable_linked_run(protocol::action_history::runs(&root),&target,&worker_session,turn) {
                if let Some(mut decision)=protocol::action_history::decisions(&root).into_iter().rev().find(|d|d.proposal_id==run.proposal_id) {
                    decision.outcome=outcome.clone();decision.at=protocol::evidence::now();
                    if let Err(error)=protocol::action_history::record_decision(&root,&decision) {eprintln!("Stop receipt journal unavailable: {error}");}
                }
            }
        }
        let name=target.file_name().unwrap_or_default().to_string_lossy();
        let message=format!("{name}: {outcome}");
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
pub(super) fn tick(delegate: &AppDelegate, focused: bool) -> bool {
    let Some(root) = protocol::desk::root().and_then(|p| p.canonicalize().ok()) else {
        return false;
    };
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
    let mut dirty = queued_changed;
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
    let mut run=protocol::action_history::Run{proposal_id:"dispatch".into(),workspace:target.display().to_string(),session:"worker".into(),turn:1,action:DispatchAction::Task,phase:"started".into(),at:1,check:None,commit:None};
    assert!(stoppable_linked_run(vec![run.clone()],target,"worker",1).is_some());
    let started=run.clone();run.phase="finished".into();run.at=2;
    assert!(stoppable_linked_run(vec![started,run],target,"worker",1).is_none());
}
