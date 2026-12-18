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
