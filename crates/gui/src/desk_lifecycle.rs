use super::*;
use protocol::{desk::{DispatchAction,Proposal},desk_policy::{self,Policy,ReviewState,DispatchReceipt},evidence::Observation};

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
}
impl Control {
    pub fn load(&mut self,root:&Path) {
        if !self.loaded {
            self.policy=desk_policy::load(root,"policy.json");
            self.review=desk_policy::load(root,"review.json");
            self.loaded=true;
        }
    }
}
pub(super) fn save_policy(delegate:&AppDelegate,value:&Value) {
    let ivars=delegate.ivars();
    let mut active=ivars.state.borrow_mut();
    let Some(root)=active.workspace.clone().filter(|p|protocol::desk::is_desk(p)) else{return};
    let result=desk_policy::from_ui(value,&protocol::desk::known_workspaces())
        .and_then(|policy|desk_policy::save(&root,"policy.json",&policy).map(|_|policy).map_err(|e|e.to_string()));
    match result {
        Ok(policy)=>{ let mut control=ivars.desk_control.borrow_mut();control.load(&root);control.policy=policy;let mut poll=ivars.evidence.borrow_mut();poll.last=None;poll.latest.clear();active.status=Some("Desk review preferences saved.".into()); }
        Err(e)=>active.status=Some(format!("Desk preferences not saved: {e}")),
    }
}
fn desk_runtime<T>(delegate:&AppDelegate,root:&Path,func:impl FnOnce(&mut WorkspaceRuntime)->T)->Option<T>{
    let ivars=delegate.ivars();
    let mut active=ivars.state.borrow_mut();
    if active.workspace.as_deref()==Some(root){return Some(func(&mut active));}
    drop(active);
    ivars.background.borrow_mut().get_mut(root).map(func)
}
fn ensure_desk(delegate:&AppDelegate,root:&Path) {
    if desk_runtime(delegate,root,|r|{if r.agent.is_none(){start_runtime(r);}}).is_some(){return;}
    let mut transcript=transcript::Transcript::default();
    session::replay_latest(root,&mut transcript);
    let mut runtime=WorkspaceRuntime{workspace:Some(root.to_owned()),active_session:session::latest_session(root),transcript,..Default::default()};
    start_runtime(&mut runtime);
    delegate.ivars().background.borrow_mut().insert(root.to_owned(),runtime);
}
fn busy(r:&WorkspaceRuntime)->bool {
    r.streaming_turn.is_some() || r.dispatch_pending || r.new_thread_pending || r.auto.active || r.pending.is_some()
}
pub(super) fn target_busy(delegate:&AppDelegate,target:&Path)->bool {
    desk_runtime(delegate,target,|r|busy(r)).unwrap_or(false)
}
pub(super) fn update_desk_receipt(delegate:&AppDelegate,root:&Path,session_id:&str,event:&Event)->Result<(),String>{
    session::append_desk_event(root,session_id,event).map_err(|e|e.to_string())?;
    desk_runtime(delegate,root,|r|{
        if r.active_session.as_deref()==Some(session_id){r.transcript.apply(event);}
    });
    Ok(())
}
pub(super) fn execute(delegate:&AppDelegate,proposal:Proposal,target:&Path,id:&str,scope:Option<protocol::task_scope::Scope>)->String {
    match proposal {
        Proposal::Direction{content,expected,..}=>match protocol::direction::write_if_unchanged(target,expected.as_deref(),&content){
            Ok(())=>{desk_runtime(delegate,target,|runtime|{
                runtime.direction=content;
                runtime.status=Some("Direction updated by approved Desk proposal".into());
                if let Some(handle)=&runtime.agent{handle.list_changes();}
            });"Direction saved to PROJECT_DIRECTION.md".into()}
            Err(e)=>format!("Not saved: {e}"),
        },
        Proposal::Dispatch{action,prompt,..}=>{
            if desk_runtime(delegate,target,|_|()).is_none(){
                let mut transcript=transcript::Transcript::default();session::replay_latest(target,&mut transcript);
                delegate.ivars().background.borrow_mut().insert(target.to_owned(),WorkspaceRuntime{workspace:Some(target.to_owned()),active_session:session::latest_session(target),transcript,..Default::default()});
            }
            desk_runtime(delegate,target,|runtime|{
                if busy(runtime){return "Not dispatched: workspace is busy".into();}
                if runtime.agent.is_none(){start_runtime(runtime);}
                if !runtime.agent.as_ref().is_some_and(|h|h.link_desk_dispatch(id,action)){return "Not dispatched: worker unavailable".into();}
                let queued=match action{
                    DispatchAction::Build=>begin_discovery(runtime,true,prompt.as_deref()),
                    DispatchAction::Maintain=>begin_discovery(runtime,false,prompt.as_deref()),
                    DispatchAction::Task=>runtime.agent.as_ref().is_some_and(|h|prompt.as_deref().is_some_and(|p|
                        if let Some(scope)=scope.clone(){h.run_scoped_task("Desk task",p,scope)}else{h.run_approved_task("Desk task",p)})),
                    DispatchAction::Auto=>{let queued=begin_auto(runtime);if queued{runtime.auto.standing_scope=scope;}queued},
                };
                if queued{runtime.dispatch_pending=true;runtime.notice=None;format!("Dispatched {} to {}",action.label(),target.file_name().unwrap_or_default().to_string_lossy())}
                else{format!("Not dispatched: {}",runtime.status.as_deref().unwrap_or("worker unavailable"))}
            }).unwrap_or_else(||"Not dispatched: worker unavailable".into())
        }
    }
}
/// Review completion may hand one approved proposal to an existing workspace runtime.
/// Record the standing authorization and consume one-use grants *before* the effect.
fn finish_review(delegate:&AppDelegate,root:&Path,run:ProactiveRun,proposals:Vec<(String,Proposal)>){
    if run.failed{return;}
    for (id,proposal) in proposals{
        let Proposal::Dispatch{action,prompt,..}=&proposal else{continue;};
        let Ok(target)=proposal.target() else{continue;};
        if target_busy(delegate,&target){continue;}
        let Some(observation)=run.evidence.iter().find(|o|o.workspace==proposal.workspace()) else{continue;};
        let ivars=delegate.ivars();
        let mut control=ivars.desk_control.borrow_mut();
        let Some(grant)=control.policy.grant_for(&target,*action,prompt.as_deref(),observation,&control.review) else{continue;};
        // Never run again from old evidence after the underlying workspace changes.
        if protocol::direction::read(&target).map(|d|d.text)!=observation.snapshot.direction {continue;}
        let receipt=Event::DeskDecision{proposal_id:id.clone(),outcome:"Approved by standing permission — dispatch not yet confirmed".into()};
        if update_desk_receipt(delegate,root,&run.session,&receipt).is_err(){continue;}
        control.review.attempts.push(DispatchReceipt{workspace:grant.workspace.clone(),action:*action,evidence_id:observation.id,approval_id:id.clone()});
        if desk_policy::save(root,"review.json",&control.review).is_err(){continue;}
        if matches!(action,DispatchAction::Task|DispatchAction::Auto){
            control.policy.grants.retain(|g|g!=&grant);
            if desk_policy::save(root,"policy.json",&control.policy).is_err(){continue;}
        }
        let scope=grant.expected_direction.as_ref().map(|direction|protocol::task_scope::Scope{authorization_id:id.clone(),workspace:grant.workspace.clone(),direction:direction.clone(),editable_paths:grant.editable_paths.clone()});
        drop(control);
        let outcome=execute(delegate,proposal,&target,&id,scope);
        let result=Event::DeskDecision{proposal_id:id,outcome:format!("{outcome} · standing permission")};
        let _=update_desk_receipt(delegate,root,&run.session,&result);
    }
}
pub(super) fn tick(delegate:&AppDelegate,focused:bool)->bool{
    let Some(root)=protocol::desk::root().and_then(|p|p.canonicalize().ok())else{return false;};
    let ivars=delegate.ivars();
    // Complete a scheduled review even if the user has switched to another workspace.
    let completed=desk_runtime(delegate,&root,|r|{
        if r.streaming_turn.is_some() || r.dispatch_pending {return None;}
        let run=r.proactive.take()?;
        let proposals=r.transcript.rows().iter().skip(run.rows).filter_map(|row|match row{
            transcript::Row::DeskProposal{proposal_id,proposal,outcome:None,..}=>Some((proposal_id.clone(),proposal.clone())),
            _=>None,
        }).collect();
        Some((run,proposals))
    }).flatten();
    let mut dirty=false;
    if let Some((run,proposals))=completed{finish_review(delegate,&root,run,proposals);dirty=true;}
    let evidence=ivars.evidence.borrow().latest.clone();
    if evidence.is_empty(){return dirty;}
    let mut control=ivars.desk_control.borrow_mut();
    control.load(&root);
    if !control.policy.due(&control.review,&evidence,protocol::evidence::now()){return dirty;}
    let desk_focused=focused && {let active=ivars.state.borrow();active.workspace.as_deref()==Some(root.as_path())&&active.desk_draft};
    if desk_focused{return dirty;}
    ensure_desk(delegate,&root);
    let available=desk_runtime(delegate,&root,|r|!busy(r)&&r.active_session.is_some()&&r.agent.is_some()).unwrap_or(false);
    if !available{return dirty;}
    let prompt=desk_chat_prompt(delegate,"Desk review · check for meaningful project changes. Compare observed outcomes and current objectives; quietly conclude if no action is useful. Only propose significant next steps. Do not dispatch or write directly.");
    control.review.observed_through=evidence.iter().map(|e|e.id).max().unwrap_or(control.review.observed_through);
    control.review.last_review_at=protocol::evidence::now();
    if desk_policy::save(&root,"review.json",&control.review).is_err(){return dirty;}
    drop(control);
    let queued=desk_runtime(delegate,&root,|r|{
        let Some(session_id)=r.active_session.clone()else{return false;};
        if r.agent.as_ref().is_some_and(|h|h.start_turn_with_images(&prompt,vec![])){
            r.dispatch_pending=true;
            r.proactive=Some(ProactiveRun{rows:r.transcript.rows().len(),session:session_id,evidence,failed:false});
            true
        }else{false}
    }).unwrap_or(false);
    dirty||queued
}
