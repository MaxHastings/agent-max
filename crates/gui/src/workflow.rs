use super::*;
use std::collections::HashSet;

#[derive(Debug, Default)]
pub(super) struct AutoState {
    pub active: bool,
    pub step: usize,
    pub phase: String,
    pub scope: Option<String>,
    pub direction_revision: Option<String>,
    pub standing_scope: Option<protocol::task_scope::Scope>,
    pub desk_id:Option<String>,
    pub foreground:bool,
    pub running: bool,
    pub progress: bool,
    pub pending_proposal: Option<(u64, String, String)>,
    pub seen: HashSet<String>,
}

impl AutoState {
    fn next(&mut self) -> Result<Option<(u64, String, String)>, &'static str> {
        if self.running {
            if !self.progress {
                return Err("No file changes observed.");
            }
            self.running = false;
            self.progress = false;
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
        Ok(Some(proposal))
    }
}

pub(super) fn advance_auto_loop(state: &mut WorkspaceRuntime) {
    if !state.auto.active {
        return;
    }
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
    } else if active_decision(state).is_some() {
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

pub(super) fn advance_card(state: &WorkspaceRuntime) -> Option<Value> {
    let (row, forks) = active_decision(state)?;
    let fork = forks
        .iter()
        .find(|f| decision::is_advance_question(&f.question))?;
    let root = state.workspace.as_ref()?;
    let source = state.roadmap_at_start.as_deref()?;
    let plan = protocol::milestones::parse(source);
    let valid = protocol::milestones::advance(source).is_some() && forks.len() == 1;
    let label = if valid {
        let current = plan.active()?;
        let mut label = format!("Complete M{} · {}", current.number, current.title);
        if let Some(next) = plan.next() {
            label.push_str(&format!(" and start M{} · {}", next.number, next.title));
        }
        label
    } else {
        "Check roadmap and request a single advance decision".into()
    };
    Some(json!({"row":row,"valid":valid,"label":label,"root":root,
        "session":state.active_session,"evidence":fork.evidence.as_deref().unwrap_or("Review the exit criteria before continuing.")}))
}

pub(super) fn load_pending(state: &mut WorkspaceRuntime) {
    state.pending = state
        .workspace
        .as_deref()
        .zip(state.active_session.as_deref())
        .and_then(|(root, id)| protocol::recovery::Pending::load(root, id));
}

#[test]
fn progress_not_round_count_controls_auto() {
    let mut state = AutoState::default();
    for n in 0..12 {
        state.pending_proposal = Some((n, "task".into(), format!("Change {n}")));
        assert!(state.next().unwrap().is_some());
        state.progress = true;
        assert!(state.next().unwrap().is_none());
    }
    assert!(state.next().is_err());
    state.pending_proposal = Some((20, "renamed".into(), "change   1".into()));
    assert!(state.next().is_err());
    state.running = true;
    assert!(state.next().is_err());
}

#[test]
fn replay_cannot_advance_a_newer_milestone() {
    let mut state = WorkspaceRuntime {
        workspace: Some(PathBuf::from(".")),
        ..Default::default()
    };
    state.transcript.apply(&Event::AssistantDelta{turn_id:1,text:"Decision: Advance to the next milestone?\nEvidence: Ready.\n- Advance (Recommended) — Start\n- Stay — Review\nRule: Check".into()});
    assert!(active_decision(&state).is_none());
    state.roadmap_at_start = Some("## Milestones\n### Milestone 1 (CURRENT): First".into());
    assert_eq!(advance_card(&state).unwrap()["valid"], true);
}
