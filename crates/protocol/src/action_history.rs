//! Durable decision/dispatch records, independent of deletable chat transcripts.
use crate::{
    desk::{DispatchAction, Proposal},
    revision::Revision,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub proposal_id: String,
    pub workspace: String,
    pub session: String,
    pub proposal: Proposal,
    pub outcome: String,
    pub at: u64,
    #[serde(default)]
    pub notify: bool,
    #[serde(default)] pub continuation_of:Option<String>,
    #[serde(default)] pub editable_paths:Vec<String>,
    #[serde(default)] pub known_no_effect:bool,
}
/// Durable lifecycle state; serialized names preserve existing journal history.
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub enum RunPhase{Requested,Started,Finished,Failed,Cancelled,Interrupted}
impl RunPhase{
    pub fn as_str(self)->&'static str{match self{Self::Requested=>"requested",Self::Started=>"started",Self::Finished=>"finished",Self::Failed=>"failed",Self::Cancelled=>"cancelled",Self::Interrupted=>"interrupted"}}
    pub fn terminal(self)->bool{matches!(self,Self::Finished|Self::Failed|Self::Cancelled|Self::Interrupted)}
}
impl std::fmt::Display for RunPhase{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str(self.as_str())}}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub proposal_id: String,
    pub workspace: String,
    pub session: String,
    pub turn: u64,
    pub action: DispatchAction,
    pub phase: RunPhase,
    pub at: u64,
    pub check: Option<Check>,
    pub commit: Option<String>,
    #[serde(default)] pub commit_error:Option<String>,
    #[serde(default)]
    pub workflow_end: Option<String>,
    #[serde(default)] pub discovery_basis:Option<DiscoveryBasis>,
    #[serde(default)] pub discovery_mode:Option<crate::planning::Mode>,
}
impl Run{
    pub fn verified_commit(&self)->bool{self.check.as_ref().is_some_and(|c|c.passed==Some(true)&&c.committed_revision.is_some())&&self.commit.is_some()}
}
/// Recover a dead worker's last exact linked turn from its own event stream.
/// Call only while holding the workspace lease (or after its worker is joined).
/// Absence of a terminal event is interruption, never manufactured success.
pub fn reconcile_dead_run(mut run:Run,events:&[crate::Event])->Run{
    if run.phase.terminal(){return run;}
    let mut inside=false;let mut started=false;
    for event in events {
        match event {
            crate::Event::DeskDispatchLinked{proposal_id,action,turn_id,session_id,..}=>{
                if inside{break;}
                inside=*proposal_id==run.proposal_id&&*action==run.action&&*turn_id==run.turn&&*session_id==run.session;
            }
            crate::Event::TurnStarted{turn_id,..} if inside=>{
                if *turn_id!=run.turn||started{break;}
                started=true;
            }
            crate::Event::VerificationObserved{turn_id,command,passed,revision,..} if inside&&started&&*turn_id==run.turn=>{
                run.check=Some(Check{command:Some(command.clone()),passed:Some(*passed),revision:revision.clone(),committed_revision:None});
            }
            crate::Event::VerificationSkipped{turn_id,..} if inside&&started&&*turn_id==run.turn=>run.check=Some(Check{command:None,passed:None,revision:None,committed_revision:None}),
            crate::Event::CommitResult{hash,error,..} if inside&&started=>{run.commit=hash.clone();run.commit_error=error.clone();}
            crate::Event::VerificationCommitted{turn_id,tested,committed} if inside&&started&&*turn_id==run.turn=>{
                if let Some(check)=run.check.as_mut().filter(|c|c.passed==Some(true)&&c.revision.as_ref()==Some(tested)){check.committed_revision=Some(committed.clone());}
            }
            crate::Event::TurnCompleted{turn_id}|crate::Event::TurnFailed{turn_id,..}|crate::Event::TurnCancelled{turn_id} if inside&&*turn_id==run.turn=>{
                run.phase=match event{crate::Event::TurnCompleted{..} if started=>RunPhase::Finished,crate::Event::TurnCancelled{..}=>RunPhase::Cancelled,crate::Event::TurnFailed{..}=>RunPhase::Failed,_=>RunPhase::Interrupted};
                return run;
            }
            _=>(),
        }
    }
    run.phase=RunPhase::Interrupted;
    run
}

/// Exact read-only discovery basis, retained for restart-safe continuation.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct DiscoveryBasis{
    pub revision:Revision,
    pub direction:crate::direction::Snapshot,
}
impl DiscoveryBasis{
    pub fn capture(root:&Path)->Option<Self>{Some(Self{revision:crate::revision::capture(root)?,direction:crate::direction::snapshot(root).ok()?})}
    pub fn current(&self,root:&Path)->bool{Self::capture(root).as_ref()==Some(self)}
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub command: Option<String>,
    pub passed: Option<bool>,
    pub revision: Option<Revision>,
    #[serde(default)]
    pub committed_revision: Option<Revision>,
}
fn append<T: Serialize>(root: &Path, name: &str, item: &T) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(name);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::other("Invalid Desk journal"));
    }
    let mut bytes = serde_json::to_vec(item)?;
    bytes.push(b'\n');
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&bytes)?;
    file.sync_data()
}
fn read<T: serde::de::DeserializeOwned>(root: &Path, name: &str) -> Vec<T> {
    let path = root.join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return vec![];
    }
    fs::File::open(path)
        .ok()
        .map(|f| {
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect()
        })
        .unwrap_or_default()
}
fn read_strict<T:serde::de::DeserializeOwned>(root:&Path,name:&str)->std::io::Result<Vec<T>>{
    let path=root.join(name);
    match path.symlink_metadata(){
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>return Ok(vec![]),
        Ok(meta) if meta.is_file()=>(),
        _=>return Err(std::io::Error::other("Desk authority journal unavailable")),
    }
    BufReader::new(fs::File::open(path)?).lines().map(|line|serde_json::from_str(&line?).map_err(std::io::Error::other)).collect()
}
pub fn read_decisions(root:&Path)->std::io::Result<Vec<Decision>>{read_strict(root,"decisions.ndjson")}
pub fn read_runs(root:&Path)->std::io::Result<Vec<Run>>{read_strict(root,"runs.ndjson")}
/// A requested or unknown continuation still consumes consent. Only a final
/// explicitly known-no-effect receipt can leave the exact original available.
pub fn continuation_consumed(decisions:&[Decision],job:&str)->bool{
    let mut latest=std::collections::BTreeMap::new();
    for d in decisions.iter().filter(|d|d.continuation_of.as_deref()==Some(job)){latest.insert(&d.proposal_id,d);}
    latest.values().any(|d|!d.known_no_effect)
}
pub fn record_decision(root: &Path, item: &Decision) -> std::io::Result<()> {
    read_decisions(root)?;
    append(root, "decisions.ndjson", item)
}
pub fn record_run(root: &Path, item: &Run) -> std::io::Result<()> {
    append(root, "runs.ndjson", item)
}
pub fn decisions(root: &Path) -> Vec<Decision> {
    read(root, "decisions.ndjson")
}
pub fn runs(root: &Path) -> Vec<Run> {
    read(root, "runs.ndjson")
}
/// Latest durable outcome wins for each proposal; queued authorization survives
/// deleting a conversation or restarting the GUI.
pub fn queued_directions(root: &Path) -> std::io::Result<Vec<Decision>> {
    let mut latest = std::collections::BTreeMap::new();
    // This reader can later perform an actual write: never recover authority
    // from only the parseable subset of a corrupt journal.
    for item in read_decisions(root)? {
        latest.insert(item.proposal_id.clone(), item);
    }
    Ok(latest
        .into_values()
        .filter(|d| {
            d.outcome == crate::desk::QUEUED_DIRECTION
                && matches!(d.proposal, Proposal::Direction { .. })
        })
        .collect())
}
/// Small model-facing pages; the append-only journals remain the source of truth.
/// The default is newest distinct actions, not every state transition. An exact
/// proposal selection returns the original decision/run records (paged).
const HISTORY_PAGE_SIZE: usize = 8;

pub fn workspace_history(
    root: &Path,
    workspace: &Path,
    evidence_id: Option<u64>,
    proposal_id: Option<&str>,
    offset: usize,
) -> serde_json::Value {
    use serde_json::json;
    let workspace = workspace.to_string_lossy();
    if evidence_id.is_some() && proposal_id.is_some() {
        return json!({"error":"Choose evidence_id or proposal_id, not both."});
    }
    let observations: Vec<_> = if proposal_id.is_some() { vec![] } else {
        crate::evidence::read(root).into_iter().rev()
            .filter(|r|r.workspace==workspace&&evidence_id.is_none_or(|id|id==r.id))
            .collect()
    };
    let mut all_decisions = Vec::new();
    let mut all_runs = Vec::new();
    if evidence_id.is_none() {
        let mut seen_decisions = std::collections::BTreeSet::new();
        let mut seen_runs = std::collections::BTreeSet::new();
        for d in decisions(root).into_iter().rev().filter(|d| d.workspace==workspace) {
            if proposal_id.is_some_and(|id| id != d.proposal_id) {continue;}
            if proposal_id.is_some() || seen_decisions.insert(d.proposal_id.clone()) { all_decisions.push(d); }
        }
        for r in runs(root).into_iter().rev().filter(|r|r.workspace==workspace) {
            if proposal_id.is_some_and(|id| id != r.proposal_id) {continue;}
            if proposal_id.is_some() || seen_runs.insert((r.proposal_id.clone(),r.session.clone(),r.turn)) { all_runs.push(r); }
        }
    }
    let totals=[observations.len(),all_decisions.len(),all_runs.len()];
    let next=offset.saturating_add(HISTORY_PAGE_SIZE);
    let evidence:Vec<_>=observations.into_iter().skip(offset).take(HISTORY_PAGE_SIZE).map(|r|{
        if evidence_id.is_some(){serde_json::to_value(r).unwrap_or_default()}else{json!({
            "id":r.id,"at":r.at,"head":r.snapshot.head,"dirty":r.snapshot.dirty,"coherent":r.snapshot.coherent,
            "verification":r.snapshot.verification.map(|v|json!({"session":v.session,"turn":v.turn,"passed":v.passed,"terminal":v.terminal,"temporary":v.temporary})),
            "verification_current_at_observation":r.snapshot.verification_current,
            "temporary_verification":r.snapshot.temporary_verification.map(|v|json!({"session":v.session,"turn":v.turn,"passed":v.passed,"terminal":v.terminal,"temporary":true,"first_attempt":v.first_attempt.map(|a|json!({"passed":a.passed,"observed_at":a.observed_at}))})),
            "temporary_verification_current_at_observation":r.snapshot.temporary_verification_current,
        })}
    }).collect();
    let decisions:Vec<_>=all_decisions.into_iter().skip(offset).take(HISTORY_PAGE_SIZE).map(|d|{
        if proposal_id.is_some(){serde_json::to_value(d).unwrap_or_default()}else{
            let (kind,action,summary)=match &d.proposal{
                Proposal::Dispatch{action,prompt,..}=>("dispatch",Some(*action),prompt.as_deref()),
                Proposal::Direction{summary,..}=>("direction",None,Some(summary.as_str())),
                Proposal::CreateWorkspace{..}=>("create_workspace",None,None),
                Proposal::RegisterWorkspace{..}=>("register_workspace",None,None),
                Proposal::VerifyWorkspace{focus,..}=>("verify_workspace",Some(DispatchAction::Verify),focus.as_deref()),
                Proposal::SelfUpdate{..}=>("self_update",None,None),
            };
            let check_mode=match &d.proposal{Proposal::VerifyWorkspace{check_mode,..}=>Some(*check_mode),_=>None};
            json!({"proposal_id":d.proposal_id,"session":d.session,"at":d.at,"kind":kind,"action":action,"check_mode":check_mode,
                   "summary":summary.map(|s|s.chars().take(240).collect::<String>()),"outcome":d.outcome.chars().take(500).collect::<String>()})
        }
    }).collect();
    let runs:Vec<_>=all_runs.into_iter().skip(offset).take(HISTORY_PAGE_SIZE).map(|r|{
        if proposal_id.is_some(){serde_json::to_value(r).unwrap_or_default()}else{json!({
            "proposal_id":r.proposal_id,"session":r.session,"turn":r.turn,"action":r.action,"phase":r.phase,"at":r.at,"commit":r.commit,
            "commit_blocked":r.commit_error.is_some(),"check":r.check.map(|c|json!({"command":c.command,"passed":c.passed,"tested_head":c.revision.map(|v|v.head),"committed_head":c.committed_revision.map(|v|v.head)})),
        })}
    }).collect();
    json!({"workspace":workspace,"observations":evidence,"human_or_standing_decisions":decisions,"actual_linked_runs":runs,
       "history_page":{"mode":if evidence_id.is_some(){"exact_evidence"}else if proposal_id.is_some(){"exact_proposal"}else{"recent_distinct_actions"},
         "offset":offset,"page_size":HISTORY_PAGE_SIZE,"next_offset":totals.iter().any(|&n|n>next).then_some(next),
         "total_observations":totals[0],"total_decisions":totals[1],"total_runs":totals[2]},
       "note":"Newest first. Recent rows are summaries; request evidence_id for an original observation or proposal_id for original decision/run transitions. Offsets refer to the live journal."})
}

#[test]
fn queued_direction_survives_restart_and_stale_document_refuses_overwrite() {
    let root = std::env::temp_dir().join(format!(
        "desk-queue-{}-{}",
        std::process::id(),
        crate::evidence::timestamp()
    ));
    let desk = root.join("desk");
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let original = "## Goal\nOriginal";
    std::fs::write(
        workspace.join(crate::direction::AUTHORITATIVE_FILE),
        original,
    )
    .unwrap();
    let expected = crate::direction::snapshot(&workspace).unwrap();
    let approved = "## Goal\nApproved later";
    let proposal = Proposal::Direction {
        workspace: workspace.display().to_string(),
        content: approved.into(),
        summary: "approved".into(),
        expected: expected.authoritative.clone(),
        expected_legacy: expected.legacy.clone(),
    };
    let mut decision = Decision {
        proposal_id: "q1".into(),
        workspace: workspace.display().to_string(),
        session: "chat".into(),
        proposal,
        outcome: crate::desk::QUEUED_DIRECTION.into(),
        at: 1,
        notify:false,
        continuation_of:None,editable_paths:vec![],known_no_effect:false,
    };
    record_decision(&desk, &decision).unwrap();
    assert_eq!(queued_directions(&desk).unwrap(), vec![decision.clone()]); // a fresh reader sees authorization
    // A mixed valid/corrupt journal must not replay the valid prefix. The
    // original durable queue stays byte-for-byte available for recovery.
    let path=desk.join("decisions.ndjson");
    let original_journal=std::fs::read(&path).unwrap();
    let mut corrupt=original_journal.clone();corrupt.extend_from_slice(b"{not-json}\n");
    std::fs::write(&path,&corrupt).unwrap();
    assert!(queued_directions(&desk).is_err());
    assert_eq!(std::fs::read(&path).unwrap(),corrupt);
    std::fs::write(&path,&original_journal).unwrap();
    assert_eq!(queued_directions(&desk).unwrap(),vec![decision.clone()]);
    assert_eq!(
        crate::direction::read_authoritative(&workspace)
            .unwrap()
            .as_deref(),
        Some(original)
    );
    crate::direction::write_snapshot(&workspace, &expected, "Independent worker edit").unwrap();
    assert!(crate::direction::write_snapshot(&workspace, &expected, approved).is_err());
    assert_eq!(
        crate::direction::read_authoritative(&workspace)
            .unwrap()
            .as_deref(),
        Some("Independent worker edit")
    );
    decision.outcome = "Not saved: Direction changed. Review again.".into();
    record_decision(&desk, &decision).unwrap();
    assert!(queued_directions(&desk).unwrap().is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_pages_distinct_actions_and_retrieves_exact_originals_without_mutating_journal() {
    let root=std::env::temp_dir().join(format!("desk-history-{}-{}",std::process::id(),crate::evidence::timestamp()));
    let workspace=root.join("project"); let workspace_name=workspace.display().to_string();
    std::fs::create_dir_all(&workspace).unwrap();
    let full_direction="original complete direction\n".repeat(300);
    let snapshot=crate::evidence::Snapshot{head:Some("0123456789abcdef".into()),branch:Some("main".into()),dirty:Some(false),commits:vec!["old commit".into()],tags_at_head:vec![],recent_tags:vec![],diff_stat:None,changed_paths:None,direction:Some(full_direction.clone()),verification:None,revision:None,verification_current:None,temporary_verification:None,temporary_verification_current:None,pending_recovery:false,coherent:true};
    for i in 0..12 {
        append(&root,"evidence.ndjson",&crate::evidence::Observation{id:i+1,at:i,workspace:workspace_name.clone(),snapshot:snapshot.clone()}).unwrap();
        let mut d=Decision{proposal_id:format!("p{i}"),workspace:workspace_name.clone(),session:"desk".into(),proposal:Proposal::Direction{workspace:workspace_name.clone(),content:full_direction.clone(),summary:format!("direction {i}"),expected:None,expected_legacy:None},outcome:"approved".into(),at:i,notify:false,continuation_of:None,editable_paths:vec![],known_no_effect:false};
        record_decision(&root,&d).unwrap();
        d.outcome="Stop requested; waiting for worker".into();record_decision(&root,&d).unwrap();
        let mut r=Run{proposal_id:format!("p{i}"),workspace:workspace_name.clone(),session:"worker".into(),turn:i,action:DispatchAction::Task,phase:RunPhase::Started,at:i,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
        record_run(&root,&r).unwrap();r.phase=RunPhase::Cancelled;record_run(&root,&r).unwrap();
    }
    let before=["evidence.ndjson","decisions.ndjson","runs.ndjson"].map(|name|fs::read(root.join(name)).unwrap());
    let first=workspace_history(&root,&workspace,None,None,0);
    for k in ["observations","human_or_standing_decisions","actual_linked_runs"]{assert_eq!(first[k].as_array().unwrap().len(),8);}
    assert_eq!(first["history_page"]["total_runs"],12);assert_eq!(first["history_page"]["next_offset"],8);
    assert_eq!(first["actual_linked_runs"][0]["phase"],"cancelled");
    assert_eq!(first["human_or_standing_decisions"][0]["outcome"],"Stop requested; waiting for worker");
    assert_eq!(first["observations"][0]["id"],12);
    assert!(!first.to_string().contains("original complete direction"));
    let second=workspace_history(&root,&workspace,None,None,8);
    assert_eq!(second["observations"].as_array().unwrap().len(),4);assert!(second["history_page"]["next_offset"].is_null());
    assert_eq!(second["observations"][3]["id"],1);
    let original=workspace_history(&root,&workspace,Some(1),None,0);
    assert_eq!(original["observations"].as_array().unwrap().len(),1);
    assert_eq!(original["observations"][0]["snapshot"]["direction"],full_direction);
    assert!(original["actual_linked_runs"].as_array().unwrap().is_empty());
    let exact=workspace_history(&root,&workspace,None,Some("p0"),0);
    assert_eq!(exact["human_or_standing_decisions"].as_array().unwrap().len(),2);
    assert_eq!(exact["human_or_standing_decisions"][1]["proposal"]["content"],full_direction);
    assert_eq!(exact["actual_linked_runs"][1]["phase"],"started");
    assert_eq!(workspace_history(&root,&root.join("other"),None,Some("p0"),0)["history_page"]["total_runs"],0);
    assert_eq!(before,["evidence.ndjson","decisions.ndjson","runs.ndjson"].map(|name|fs::read(root.join(name)).unwrap()));
    fs::remove_dir_all(root).unwrap();
}

/// The durable checkpoint for an explicitly started whole-project objective.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Objective {
    pub id:String,
    pub workspace:String,
    pub goal:String,
    #[serde(default)] pub bounded_outcome:bool,
    #[serde(default)] pub queued_after:Option<String>,
    pub editable_paths:Vec<String>,
    pub basis:DiscoveryBasis,
    pub stage:ObjectiveStage,
    pub step:usize,
    pub detail:String,
    pub previous_turn:Option<u64>,
    pub previous_session:Option<String>,
    #[serde(default)] pub verified_milestone:Option<u32>,
    #[serde(default)] pub seen_work:Vec<String>,
    #[serde(default)] pub stop_requested:bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum ObjectiveStage { Queued, Planning, Implementing, Recovering, Advancing, Paused, Completed, Cancelled }
impl ObjectiveStage {
    pub fn active(self)->bool{matches!(self,Self::Planning|Self::Implementing|Self::Recovering|Self::Advancing)}
}
pub fn record_objective(root:&Path,item:&Objective)->std::io::Result<()>{read_objectives(root)?;append(root,"objectives.ndjson",item)}
/// An unreadable or partial objective record is not permission to resume.
pub fn read_objectives(root:&Path)->std::io::Result<Vec<Objective>>{
    let path=root.join("objectives.ndjson");
    match path.symlink_metadata(){
        Err(error) if error.kind()==std::io::ErrorKind::NotFound=>return Ok(vec![]),
        Ok(meta) if meta.is_file()=>{},
        _=>return Err(std::io::Error::other("Objective journal unavailable")),
    }
    let mut latest=std::collections::BTreeMap::new();
    for (index,line) in BufReader::new(fs::File::open(path)?).lines().enumerate(){
        let item:Objective=serde_json::from_str(&line?).map_err(std::io::Error::other)?;
        latest.insert(item.id.clone(),(index,item));
    }
    let mut latest:Vec<_>=latest.into_values().collect();latest.sort_by_key(|(index,_)|*index);
    Ok(latest.into_iter().map(|(_,item)|item).collect())
}
pub fn objectives(root:&Path)->Vec<Objective>{read_objectives(root).unwrap_or_default()}

#[test]
fn malformed_objective_journal_never_looks_like_empty_authority(){
    let root=std::env::temp_dir().join(format!("objective-journal-{}",std::process::id()));
    fs::create_dir_all(&root).unwrap();
    assert!(read_objectives(&root).unwrap().is_empty());
    fs::write(root.join("objectives.ndjson"),b"{incomplete").unwrap();
    assert!(read_objectives(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dead_worker_reconciliation_never_turns_missing_terminal_into_success(){
    let run=Run{proposal_id:"exact".into(),workspace:"/fixture".into(),session:"worker".into(),turn:4,action:DispatchAction::Task,phase:RunPhase::Started,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    let linked=crate::Event::DeskDispatchLinked{proposal_id:"exact".into(),action:DispatchAction::Task,turn_id:4,session_id:"worker".into(),mode:None};
    let started=crate::Event::TurnStarted{turn_id:4,prompt:"work".into()};
    let wrong=crate::Event::TurnCompleted{turn_id:5};
    assert_eq!(reconcile_dead_run(run.clone(),&[linked.clone(),started.clone(),wrong]).phase,RunPhase::Interrupted);
    assert_eq!(reconcile_dead_run(run.clone(),&[linked.clone(),started.clone(),crate::Event::TurnCancelled{turn_id:4}]).phase,RunPhase::Cancelled);
    assert_eq!(reconcile_dead_run(run.clone(),&[linked,started,crate::Event::TurnCompleted{turn_id:4}]).phase,RunPhase::Finished);
    assert_eq!(reconcile_dead_run(run,&[crate::Event::TurnCompleted{turn_id:4}]).phase,RunPhase::Interrupted);
}

#[test]
fn malformed_authority_and_unknown_continuation_never_authorize_retry(){
    let root=std::env::temp_dir().join(format!("strict-authority-{}-{}",std::process::id(),crate::evidence::timestamp()));
    fs::create_dir_all(&root).unwrap();
    let mut item=Decision{proposal_id:"next".into(),workspace:"/fixture".into(),session:"desk".into(),proposal:Proposal::Dispatch{workspace:"/fixture".into(),action:DispatchAction::Task,prompt:None,expected_direction:None,expected_revision:None},outcome:"Requested".into(),at:1,notify:true,continuation_of:Some("old".into()),editable_paths:vec![],known_no_effect:false};
    record_decision(&root,&item).unwrap();
    assert!(continuation_consumed(&read_decisions(&root).unwrap(),"old"));
    item.known_no_effect=true;item.outcome="Explicitly not dispatched".into();record_decision(&root,&item).unwrap();
    assert!(!continuation_consumed(&read_decisions(&root).unwrap(),"old"));
    fs::OpenOptions::new().append(true).open(root.join("decisions.ndjson")).unwrap().write_all(b"{partial").unwrap();
    assert!(read_decisions(&root).is_err());
    assert!(record_decision(&root,&item).is_err());
    fs::remove_dir_all(root).unwrap();
}
