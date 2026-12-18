//! One local checkpoint for the latest approved task in each thread.
//! Retained local verification is data, executable only through the confined check gate.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ownership {
    pub head: String,
    pub branch: String,
    pub initial_dirty: std::collections::BTreeSet<String>,
    pub initial_staged: std::collections::BTreeSet<String>,
    pub owned: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub conflict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCheck {
    pub command: String,
    pub scratch_outputs: Vec<crate::task_scope::ScratchOutput>,
}

impl LocalCheck {
    pub fn valid(&self) -> bool {
        crate::planning::Result::Verification {
            command: self.command.clone(), purpose: "Retained task check".into(),
            scratch_outputs: self.scratch_outputs.clone(), requires_trusted: false,
        }.allowed(crate::planning::Mode::Verification)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub authority: Option<crate::desk::TaskAuthority>,
    #[serde(default)]
    pub direction: Option<crate::direction::Snapshot>,
    pub title: String,
    pub description: String,
    pub stage: String,
    #[serde(default)]
    pub ownership: Option<Ownership>,
    /// New checkpoints prove that a missing local check has never been attempted.
    #[serde(default)]
    pub check_history_complete: bool,
    #[serde(default)]
    pub local_check: Option<LocalCheck>,
    #[serde(default)]
    pub continuation_of: Option<String>,
    #[serde(default)]
    pub verified_uncommitted:Option<crate::revision::Revision>,
}

fn path(root: &Path, id: &str) -> io::Result<PathBuf> {
    if id.is_empty() || id.contains('/') || id.contains("..") || id == "." {
        return Err(io::Error::other("Invalid thread"));
    }
    let dir = root.join(".pi/sessions").join(id);
    for current in [root.join(".pi"), root.join(".pi/sessions"), dir.clone()] {
        if !current.symlink_metadata()?.is_dir() { return Err(io::Error::other("Unsafe checkpoint directory")); }
    }
    if !dir.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(io::Error::other("Invalid checkpoint directory"));
    }
    Ok(dir.join("pending.json"))
}

/// Exactly one ordinary, readable checkpoint; uncertainty blocks mutation.
pub fn sole_pending(root: &Path) -> io::Result<Option<(String, Pending)>> {
    for dir in [root.join(".pi"), root.join(".pi/sessions")] {
        match dir.symlink_metadata() {
            Ok(m) if m.is_dir() => (),
            Ok(_) => return Err(io::Error::other("Unsafe checkpoint directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    let mut found = None;
    for entry in fs::read_dir(root.join(".pi/sessions"))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() { return Err(io::Error::other("Unsafe checkpoint session")); }
        if !kind.is_dir() { continue; }
        let file = entry.path().join("pending.json");
        match file.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            Ok(m) if !m.is_file() => return Err(io::Error::other("Unsafe checkpoint file")),
            Ok(_) => (),
        }
        if found.is_some() { return Err(io::Error::other("Multiple interrupted tasks")); }
        let id = entry.file_name().into_string().map_err(|_| io::Error::other("Invalid checkpoint session"))?;
        let pending = Pending::load(root, &id).ok_or_else(||io::Error::other("Malformed interrupted task"))?;
        found = Some((id, pending));
    }
    Ok(found)
}

/// The exact interrupted local objective whose retained edits would be adopted
/// by a new request. This is proposed-effect data, never authority on its own.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct ForegroundContinuation {
    pub pending_session:String,
    pub task_id:String,
    pub prior_goal:String,
    pub owned_paths:Vec<String>,
    pub prior_scope:Vec<String>,
}
pub fn foreground_continuation(desk:&Path,target:&Path)->Option<ForegroundContinuation>{
    crate::action_history::read_decisions(desk).ok()?;
    let (pending_session,pending)=sole_pending(target).ok().flatten()?;
    let task_id=pending.task_id.as_ref()?;
    let ownership=pending.ownership.as_ref()?;
    if !pending.check_history_complete||!matches!(pending.authority,Some(crate::desk::TaskAuthority::Foreground{..}))||pending.direction.as_ref()!=crate::direction::snapshot(target).ok().as_ref()||ownership.conflict.is_some(){return None;}
    let workspace=target.to_string_lossy();
    let original=crate::action_history::read_objectives(desk).ok()?.into_iter().find(|o|o.id==*task_id&&o.workspace==workspace&&(matches!(o.stage,crate::action_history::ObjectiveStage::Paused|crate::action_history::ObjectiveStage::Cancelled)||(o.stage==crate::action_history::ObjectiveStage::Completed&&pending.verified_uncommitted.as_ref()==crate::revision::capture(target).as_ref()&&pending.verified_uncommitted.is_some())))?;
    let run=crate::action_history::read_runs(desk).ok()?.into_iter().rev().find(|r|r.proposal_id==*task_id&&r.workspace==workspace)?;
    if run.verified_commit(){return None;}
    // A dead worker may never have emitted a terminal receipt. The exclusive
    // lease, exact checkpoint identity and old authority distinguish this
    // interruption from a live worker; never infer completion.
    if !run.phase.terminal()&&crate::lease::acquire(target).is_err(){return None;}
    Some(ForegroundContinuation{pending_session,task_id:task_id.clone(),prior_goal:original.goal,owned_paths:ownership.owned.keys().cloned().collect(),prior_scope:original.editable_paths})
}

/// Worker startup already holds the exclusive workspace lease, proving an old
/// worker cannot still own this exact pending turn. Reconcile it before the new
/// idle worker takes up the lease (otherwise Desk could mistake idle ownership
/// for the old interrupted process still running).
pub fn reconcile_dead_pending_run(desk:&Path,target:&Path)->io::Result<()>{
    let Some((_,pending))=sole_pending(target)? else{return Ok(());};
    let Some(task_id)=pending.task_id else{return Ok(());};
    if !matches!(pending.authority,Some(crate::desk::TaskAuthority::Foreground{..})){return Ok(());}
    let Some(run)=crate::action_history::read_runs(desk)?.into_iter().rev().find(|r|r.proposal_id==task_id&&Path::new(&r.workspace)==target) else{return Ok(());};
    if run.phase.terminal(){return Ok(());}
    let events=path(target,&run.session).ok().and_then(|p|{
        let path=p.with_file_name("events.ndjson");
        if !path.symlink_metadata().ok()?.is_file(){return None;}
        let text=fs::read_to_string(path).ok()?;
        text.lines().map(|line|serde_json::from_str::<crate::Event>(line).ok()).collect::<Option<Vec<_>>>()
    }).unwrap_or_default();
    let run=crate::action_history::reconcile_dead_run(run,&events);
    crate::action_history::record_run(desk,&run)
}

pub fn has_unresolved(root:&Path)->bool{
    !matches!(sole_pending(root), Ok(None))
}
impl Pending {
    pub fn save(&self, root: &Path, id: &str) -> io::Result<()> {
        let dest = path(root, id)?;
        let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(&serde_json::to_vec(self)?)?;
            file.sync_all()?;
            fs::rename(&tmp, dest)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub fn load(root: &Path, id: &str) -> Option<Self> {
        let dest = path(root, id).ok()?;
        if !dest.symlink_metadata().ok()?.is_file() {
            return None;
        }
        serde_json::from_slice(&fs::read(dest).ok()?).ok()
    }

    /// Atomic replacement of the same checkpoint under the worker's existing workspace lease.
    pub fn replace(&self, root:&Path, id:&str, next:&Self)->io::Result<()> {
        if Self::load(root,id).as_ref()!=Some(self) { return Err(io::Error::other("Checkpoint changed")); }
        next.save(root,id)
    }

    pub fn clear(&self, root: &Path, id: &str) -> io::Result<()> {
        if Self::load(root, id).as_ref() != Some(self) {
            return Err(io::Error::other("Checkpoint changed"));
        }
        fs::remove_file(path(root, id)?)
    }

    pub fn inspection(&self) -> String {
        format!("Inspect this interrupted task read-only. Check current files first. Previous actions may already have succeeded. Do not repeat them. Propose only remaining work for explicit approval. Ask if uncertain.\nLast checkpoint: {}\nTask: {}\n{}",self.stage,self.title,self.description)
    }
}

#[test]
fn checkpoint_survives_restart_and_stale_clear_is_refused() {
    let root = std::env::temp_dir().join(format!("recovery-{}", std::process::id()));
    fs::create_dir_all(root.join(".pi/sessions/test")).unwrap();
    let mut task = Pending {
        task_id: None,
        authority: None,
        direction: None,
        title: "Example".into(),
        description: "Fix tests".into(),
        stage: "Starting".into(),
        ownership: None, check_history_complete:false, local_check:None, continuation_of:None,verified_uncommitted:None,
    };
    task.save(&root, "test").unwrap();
    let old = Pending::load(&root, "test").unwrap();
    task.stage = "Verifying".into();
    task.save(&root, "test").unwrap();
    assert!(old.clear(&root, "test").is_err());
    assert_eq!(Pending::load(&root, "test").unwrap(), task);
    assert!(task.save(&root, "../other").is_err());
    task.clear(&root, "test").unwrap();
    assert!(Pending::load(&root, "test").is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unresolved_checkpoint_in_any_thread_blocks_mutating_handoff(){
    let root=std::env::temp_dir().join(format!("recovery-all-{}",std::process::id()));
    let old=root.join(".pi/sessions/older");
    let newer=root.join(".pi/sessions/newer");
    fs::create_dir_all(&old).unwrap();fs::create_dir_all(&newer).unwrap();
    assert!(!has_unresolved(&root));
    fs::write(old.join("pending.json"),"malformed but unresolved").unwrap();
    assert!(has_unresolved(&root));
    fs::remove_file(old.join("pending.json")).unwrap();
    assert!(!has_unresolved(&root));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn recovery_selection_rejects_ambiguous_or_unsafe_checkpoint_paths(){
    let root=std::env::temp_dir().join(format!("recovery-select-{}",std::process::id()));
    let a=root.join(".pi/sessions/a");let b=root.join(".pi/sessions/b");
    fs::create_dir_all(&a).unwrap();fs::create_dir_all(&b).unwrap();
    let prior=Pending{task_id:Some("a".into()),authority:None,direction:None,title:"Task".into(),description:"Prior".into(),stage:"Stopped".into(),ownership:None,check_history_complete:true,local_check:None,continuation_of:None,verified_uncommitted:None};
    prior.save(&root,"a").unwrap();
    assert_eq!(sole_pending(&root).unwrap(),Some(("a".into(),prior.clone())));
    fs::write(b.join("pending.json"),"broken").unwrap();
    assert!(sole_pending(&root).is_err());
    fs::remove_file(b.join("pending.json")).unwrap();
    std::os::unix::fs::symlink(a.join("pending.json"),b.join("pending.json")).unwrap();
    assert!(sole_pending(&root).is_err());
    fs::remove_file(b.join("pending.json")).unwrap();
    fs::remove_dir(&b).unwrap();
    std::os::unix::fs::symlink(&a,&b).unwrap();
    assert!(sole_pending(&root).is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn fresh_worker_lease_reconciles_exact_prior_pending_turn_without_inventing_success(){
    use crate::{action_history::{Run,RunPhase},desk::{DirectTaskGuard,DispatchAction,TaskAuthority}};
    let temp=std::env::temp_dir().join(format!("recover-dead-worker-{}-{}",std::process::id(),crate::evidence::timestamp()));
    let root=temp.join("workspace");let desk=temp.join("desk");
    fs::create_dir_all(root.join(".pi/sessions/worker")).unwrap();
    let root=root.canonicalize().unwrap();
    let revision=crate::revision::Revision{head:"h".into(),branch:None,fingerprint:"f".into(),content_fingerprint:None};
    let guard=DirectTaskGuard{workspace:root.to_string_lossy().into_owned(),direction:None,revision,named_paths:vec![]};
    let pending=Pending{task_id:Some("job".into()),authority:Some(TaskAuthority::Foreground{guard}),direction:None,title:"Prior task".into(),description:"Work".into(),stage:"Recorded output".into(),ownership:None,check_history_complete:true,local_check:None,continuation_of:None,verified_uncommitted:None};
    pending.save(&root,"worker").unwrap();
    let run=Run{proposal_id:"job".into(),workspace:root.to_string_lossy().into_owned(),session:"worker".into(),turn:4,action:DispatchAction::Complete,phase:RunPhase::Started,at:1,check:None,commit:None,commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
    crate::action_history::record_run(&desk,&run).unwrap();
    let events=[crate::Event::DeskDispatchLinked{proposal_id:"job".into(),action:DispatchAction::Complete,turn_id:4,session_id:"worker".into(),mode:None},crate::Event::TurnStarted{turn_id:4,prompt:"work".into()}];
    fs::write(root.join(".pi/sessions/worker/events.ndjson"),events.iter().map(|e|e.to_line().unwrap()+"\n").collect::<String>()).unwrap();
    let lease=crate::lease::acquire(&root).unwrap();
    reconcile_dead_pending_run(&desk,&root).unwrap();
    let runs=crate::action_history::read_runs(&desk).unwrap();
    assert_eq!(runs.last().unwrap().phase,RunPhase::Interrupted);assert!(!runs.last().unwrap().verified_commit());
    reconcile_dead_pending_run(&desk,&root).unwrap();
    assert_eq!(crate::action_history::read_runs(&desk).unwrap().len(),runs.len());
    assert_eq!(sole_pending(&root).unwrap().unwrap().1,pending);
    drop(lease);fs::remove_dir_all(temp).unwrap();
}
