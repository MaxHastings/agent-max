//! Desk's durable evidence. All facts derive from Git and harness events, never model prose.
use crate::Event;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub dirty: Option<bool>,
    pub commits: Vec<String>,
    #[serde(default)]
    pub tags_at_head: Vec<String>,
    #[serde(default)]
    pub recent_tags: Vec<String>,
    pub diff_stat: Option<String>,
    pub changed_paths: Option<String>,
    pub direction: Option<String>,
    pub verification: Option<Verification>,
    #[serde(default)]
    pub revision: Option<crate::revision::Revision>,
    #[serde(default)]
    pub verification_current: Option<bool>,
    /// Latest one-off check, separate from ordinary saved/task check evidence.
    #[serde(default)]
    pub temporary_verification: Option<Verification>,
    #[serde(default)]
    pub temporary_verification_current: Option<bool>,
    #[serde(default)]
    pub pending_recovery: bool,
    #[serde(default)]
    pub coherent: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verification {
    pub session: String,
    pub turn: u64,
    pub command: Option<String>,
    pub passed: Option<bool>,
    pub terminal: String,
    #[serde(default)]
    pub revision: Option<crate::revision::Revision>,
    #[serde(default)]
    pub observed_at: Option<u64>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub committed_revision: Option<crate::revision::Revision>,
    /// A one-off confined check is actual evidence, never saved gate authority.
    #[serde(default)]
    pub temporary:bool,
    /// First actual failed check, retained when an independently authorized
    /// diagnostic follow-up is observed in the same temporary turn.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub first_attempt:Option<TemporaryAttempt>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct TemporaryAttempt{
    pub command:Option<String>,
    pub passed:Option<bool>,
    pub revision:Option<crate::revision::Revision>,
    pub observed_at:Option<u64>,
}
impl TemporaryAttempt{
    fn observed(check:&Verification)->Self{
        Self{command:check.command.clone(),passed:check.passed,revision:check.revision.clone(),observed_at:check.observed_at}
    }
    pub fn outcome(&self)->CheckOutcome{CheckOutcome::observed(self.passed,self.revision.as_ref())}
}
/// Actual temporary executor events for one exact turn, in execution order.
/// A diagnosis is not an observation and never counts as a result.
pub fn temporary_attempts(events:&[Event],turn:u64)->Vec<TemporaryAttempt>{
    events.iter().filter_map(|e|match e{
        Event::VerificationObserved{turn_id,command,passed,revision,observed_at,temporary:true}if *turn_id==turn=>Some(TemporaryAttempt{command:Some(command.clone()),passed:Some(*passed),revision:revision.clone(),observed_at:*observed_at}),
        _=>None,
    }).collect()
}
/// A process's unsuccessful exit is not an assertion verdict. These are
/// derived from the existing native observation, not another authoritative log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum CheckOutcome { Passed, Unsuccessful, NotExecuted, Unconfirmed }
impl CheckOutcome {
    pub fn observed(passed:Option<bool>,revision:Option<&crate::revision::Revision>)->Self{
        match (passed,revision){
            (Some(true),Some(_))=>Self::Passed,
            (Some(false),Some(_))=>Self::Unsuccessful,
            (None,_)=>Self::NotExecuted,
            _=>Self::Unconfirmed,
        }
    }
    pub fn temporary_summary(self)->&'static str{
        match self{
            Self::Passed=>"Temporary confined verification passed at the tested revision.",
            Self::Unsuccessful=>"Temporary confined verification failed to pass. The requested behavior was not established; command failure alone does not disprove it.",
            Self::NotExecuted=>"Temporary confined verification did not execute an actual check.",
            Self::Unconfirmed=>"Temporary confined verification did not establish a result on the exact authorized source snapshot.",
        }
    }
}

/// The native executor's paired output, not arbitrary model prose. Bounded
/// diagnostic evidence remains untrusted data and never extends authorization.
pub fn verification_diagnostic(events:&[Event],turn:u64,command:&str)->Option<String>{
    let mut call_id=None;
    let mut result=None;
    for event in events{
        match event{
            Event::ToolCall{turn_id,call_id:id,name,input} if *turn_id==turn&&name=="verify"&&input==command=>{call_id=Some(id);result=None;},
            Event::ToolResult{turn_id,call_id:id,name,output} if *turn_id==turn&&name=="verify"&&call_id==Some(id)=>{
                result=Some(output.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(480).collect());
            },
            _=>{}
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub id: u64,
    pub at: u64,
    pub workspace: String,
    pub snapshot: Snapshot,
}
fn git(path: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(path)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
pub fn public_path(raw: &str) -> bool {
    let path = Path::new(raw);
    if raw.is_empty()
        || raw.contains(['\\', ':'])
        || raw.chars().any(char::is_control)
        || path.components().any(|c| match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy().to_ascii_lowercase();
                n.starts_with('.')
                    || matches!(
                        n.as_str(),
                        "target"
                            | "node_modules"
                            | "dist"
                            | "vendor"
                            | "build"
                            | "credentials"
                            | "secrets"
                    )
                    || n.contains("credential")
                    || n.contains("secret")
                    || n.contains("password")
                    || n.contains("private_key")
                    || n.contains("token_cache")
            }
            _ => true,
        })
    {
        return false;
    }
    true
}
/// Historical native result captured at the actual completed verified commit.
/// Relative names only; current existence may be checked cheaply without
/// implying the current bytes or the whole repository are still verified.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct RecordedArtifacts{
    pub workspace:String,
    pub verified_revision:crate::revision::Revision,
    pub changed_files:Vec<String>,
    pub public_changed_file_count:usize,
}
impl RecordedArtifacts{
    pub fn present_files(&self,root:&Path)->Vec<String>{
        if root.to_str()!=Some(&self.workspace){return vec![];}
        self.changed_files.iter().take(12).filter(|raw|public_path(raw)&&raw.as_str()!="PROJECT_DIRECTION.md").filter(|raw|{
            let path=root.join(raw);
            path.symlink_metadata().is_ok_and(|m|m.is_file())&&path.canonicalize().ok().as_ref()==Some(&path)
        }).cloned().collect()
    }
}
/// Historical changed public regular paths from the exact verified commit,
/// not the potentially newer working tree or model-guessed entrypoints.
pub fn verified_commit_files(root:&Path, run:&crate::action_history::Run)->Option<Vec<String>>{
    if !run.verified_commit() || run.phase!=crate::action_history::RunPhase::Finished{return None;}
    let recorded=run.commit.as_deref()?;
    let hash=&run.check.as_ref()?.committed_revision.as_ref()?.head;
    if recorded.len()<12||!hash.starts_with(recorded)||!matches!(hash.len(),40|64)||!hash.bytes().all(|b|b.is_ascii_hexdigit()){return None;}
    let out=Command::new("git").env("GIT_OPTIONAL_LOCKS","0").env_remove("GIT_DIR").env_remove("GIT_WORK_TREE")
        .args(["-c","core.fsmonitor=false","diff-tree","--root","--no-commit-id","--no-renames","--diff-filter=AM","--raw","-r","-z",hash])
        .current_dir(root).output().ok()?;
    if !out.status.success(){return None;}
    let names=std::str::from_utf8(&out.stdout).ok()?;
    let mut entries=names.split_terminator('\0');
    let mut result=vec![];
    while let Some(header)=entries.next(){
        let mut metadata=header.strip_prefix(':')?.split_whitespace();
        metadata.next()?;
        let mode=metadata.next()?;
        let raw=entries.next()?;
        if matches!(mode,"100644"|"100755")&&public_path(raw)&&raw!="PROJECT_DIRECTION.md"{result.push(raw.to_owned());}
    }
    Some(result)
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Only explicit harness verification events qualify. A finished chat or model assurance is not a check.
fn verification(path: &Path) -> (Option<Verification>,Option<Verification>) {
    let dirs = crate::desk::sessions(path);
    let Ok(entries)=fs::read_dir(dirs) else {return (None,None);};
    let mut logs: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|e| e.path())
        .collect();
    logs.sort();
    let mut newest: [Option<Verification>;2] = [None,None];
    for dir in logs.into_iter().rev() {
        let log = dir.join("events.ndjson");
        if !log.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(file) = fs::File::open(log) else {
            continue;
        };
        let Some(name)=dir.file_name() else {continue;};
        let session = name.to_string_lossy().into_owned();
        let mut last: [Option<Verification>;2] = [None,None];
        let mut terminal = BTreeMap::new();
        let mut temporary_turns=std::collections::BTreeSet::new();
        let mut native_check_events=Vec::new();
        for event in BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Event>(&line).ok())
        {
            if matches!(&event,Event::TurnStarted{..}){native_check_events.clear();}
            if matches!(&event,Event::ToolCall{name,..}|Event::ToolResult{name,..} if name=="verify"){native_check_events.push(event.clone());}
            match event {
                Event::DeskDispatchLinked{turn_id,action:crate::desk::DispatchAction::Verify,mode:Some(crate::planning::Mode::Verification),..}=>{temporary_turns.insert(turn_id);},
                Event::VerificationObserved {
                    turn_id,
                    command,
                    passed,
                    revision,
                    observed_at,
                    temporary,
                } => {
                    let temporary=temporary||temporary_turns.contains(&turn_id);
                    let reason=if temporary&&!passed{
                        let summary=CheckOutcome::observed(Some(passed),revision.as_ref()).temporary_summary();
                        Some(format!("{summary}{}",verification_diagnostic(&native_check_events,turn_id,&command).map_or(String::new(),|output|format!(" Actual check output (diagnostic data): {output}"))))
                    }else{None};
                    let first_attempt=if temporary{last[1].as_ref().filter(|prior|prior.turn==turn_id&&prior.passed==Some(false)).map(|prior|prior.first_attempt.clone().unwrap_or_else(||TemporaryAttempt::observed(prior))).or_else(||last[1].as_ref().filter(|prior|prior.turn==turn_id).and_then(|prior|prior.first_attempt.clone()))}else{None};
                    last[usize::from(temporary)] = Some(Verification {
                        session: session.clone(),
                        turn: turn_id,
                        command: Some(command),
                        passed: Some(passed),
                        terminal: String::new(),
                        revision,
                        observed_at,
                        reason,
                        committed_revision: None,
                        temporary,first_attempt,
                    })
                }
                Event::VerificationSkipped {
                    turn_id,
                    reason,
                    observed_at,
                    temporary,
                } => {
                    let temporary=temporary||temporary_turns.contains(&turn_id);
                    let first_attempt=if temporary{last[1].as_ref().filter(|prior|prior.turn==turn_id&&prior.passed==Some(false)).map(|prior|prior.first_attempt.clone().unwrap_or_else(||TemporaryAttempt::observed(prior))).or_else(||last[1].as_ref().filter(|prior|prior.turn==turn_id).and_then(|prior|prior.first_attempt.clone()))}else{None};
                    last[usize::from(temporary)] = Some(Verification {
                        session: session.clone(),
                        turn: turn_id,
                        command: None,
                        passed: None,
                        terminal: String::new(),
                        revision: None,
                        observed_at,
                        reason: Some(reason),
                        committed_revision: None,
                        temporary,first_attempt,
                    })
                }
                Event::VerificationCommitted {
                    turn_id,
                    tested,
                    committed,
                } => {
                    if let Some(check) = last[0]
                        .as_mut()
                        .filter(|r| r.turn == turn_id && r.revision.as_ref() == Some(&tested))
                    {
                        check.committed_revision = Some(committed);
                    }
                }
                Event::TurnCompleted { turn_id } => {
                    terminal.insert(turn_id, "finished");
                }
                Event::TurnFailed { turn_id, .. } => {
                    terminal.insert(turn_id, "failed");
                }
                Event::TurnCancelled { turn_id } => {
                    terminal.insert(turn_id, "cancelled");
                }
                _ => {}
            }
        }
        for (latest, mut record) in newest.iter_mut().zip(last).filter_map(|(latest,record)|record.map(|record|(latest,record))) {
            record.terminal = terminal
                .get(&record.turn)
                .copied()
                .unwrap_or("in progress or interrupted")
                .into();
            if latest
                .as_ref()
                .is_none_or(|old| record.observed_at.unwrap_or(0) > old.observed_at.unwrap_or(0))
            {
                *latest = Some(record);
            }
        }
    }
    let [ordinary,temporary]=newest;
    (ordinary,temporary)
}

pub fn snapshot(path: &Path) -> Snapshot {
    let revision = crate::revision::capture(path);
    let (verification,temporary_verification) = verification(path);
    let current=|check:&Verification| {
        check.passed == Some(true)
            && check.revision.is_some()
            && (check.revision == revision
                || check
                    .committed_revision
                    .as_ref()
                    .is_some_and(|committed| Some(committed) == revision.as_ref()))
            && check.terminal == "finished"
    };
    let verification_current=verification.as_ref().map(current);
    let temporary_verification_current=temporary_verification.as_ref().map(current);
    let mut snapshot = Snapshot {
        head: git(path, &["rev-parse", "HEAD"]),
        branch: git(path, &["branch", "--show-current"]),
        dirty: git(
            path,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=normal",
                "--",
                ".",
                ":(exclude).pi",
            ],
        )
        .map(|s| !s.is_empty()),
        commits: git(path, &["log", "-5", "--format=%h %s"])
            .map(|s| s.lines().map(str::to_owned).collect())
            .unwrap_or_default(),
        tags_at_head: git(path,&["tag","--points-at","HEAD"]).map(|s|s.lines().map(str::to_owned).collect()).unwrap_or_default(),
        recent_tags: git(path,&["tag","--list","--sort=-version:refname"]).map(|s|s.lines().take(5).map(str::to_owned).collect()).unwrap_or_default(),
        diff_stat: git(
            path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--stat",
                "HEAD",
                "--",
                ".",
                ":(exclude).pi",
            ],
        ),
        changed_paths: git(
            path,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=normal",
                "--",
                ".",
                ":(exclude).pi",
            ],
        ),
        direction: crate::direction::read(path).map(|d| d.text),
        verification,
        revision,
        verification_current,
        temporary_verification,
        temporary_verification_current,
        pending_recovery: crate::recovery::has_unresolved(path),
        coherent: true,
    };
    if crate::revision::capture(path) != snapshot.revision {
        // Do not persist/dispatch from a mixture of two different worktree revisions.
        snapshot.coherent = false;
        snapshot.revision = None;
        snapshot.verification_current = None;
        snapshot.temporary_verification_current = None;
    }
    snapshot
}
pub fn read(root: &Path) -> Vec<Observation> {
    let path = root.join("evidence.ndjson");
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return vec![];
    }
    fs::File::open(path)
        .ok()
        .map(|f| {
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok())
                .collect()
        })
        .unwrap_or_default()
}
pub fn observe(root: &Path, workspaces: &[PathBuf]) -> std::io::Result<Vec<Observation>> {
    let history = read(root);
    let mut previous = BTreeMap::new();
    for record in &history {
        previous.insert(record.workspace.as_str(), &record.snapshot);
    }
    let mut id = history.last().map_or(0, |e| e.id);
    let mut new = Vec::new();
    for path in workspaces {
        let workspace = path.to_string_lossy().into_owned();
        let snapshot = snapshot(path);
        if !snapshot.coherent {
            continue;
        }
        if previous
            .get(workspace.as_str())
            .is_some_and(|s| **s == snapshot)
        {
            continue;
        }
        id += 1;
        new.push(Observation {
            id,
            at: now(),
            workspace,
            snapshot,
        });
    }
    if new.is_empty() {
        return Ok(new);
    }
    fs::create_dir_all(root)?;
    let path = root.join("evidence.ndjson");
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::other("Invalid Desk evidence file"));
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for item in &new {
        writeln!(file, "{}", serde_json::to_string(item)?)?;
    }
    file.sync_data()?;
    Ok(new)
}
pub fn recent(root: &Path, paths: &[PathBuf]) -> Vec<Observation> {
    let mut latest = BTreeMap::new();
    for item in read(root) {
        if paths
            .iter()
            .any(|p| p.as_os_str() == item.workspace.as_str())
        {
            latest.insert(item.workspace.clone(), item);
        }
    }
    latest.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_changed_paths_are_exact_historical_public_regular_files(){
        use crate::action_history::{Run,RunPhase,Check};
        let root=std::env::temp_dir().join(format!("verified-files-{}-{}",std::process::id(),timestamp()));
        fs::create_dir_all(&root).unwrap();
        let root=root.canonicalize().unwrap();
        assert!(git(&root,&["init","-q"]).is_some());
        assert!(git(&root,&["-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","--allow-empty","-qm","baseline"]).is_some());
        for (name,body) in [("toy.html","<html>toy</html>"),("PROJECT_DIRECTION.md","Goal"),("private_key.txt","withheld"),(".hidden","withheld")]{fs::write(root.join(name),body).unwrap();}
        #[cfg(unix)]
        std::os::unix::fs::symlink("toy.html",root.join("alias.html")).unwrap();
        assert!(git(&root,&["add","--all"]).is_some());
        let tested=crate::revision::capture(&root).unwrap();
        assert!(git(&root,&["-c","user.name=Fixture","-c","user.email=fixture@example.invalid","commit","-qm","actual"]).is_some());
        let committed=crate::revision::capture(&root).unwrap();
        let run=Run{proposal_id:"job".into(),workspace:root.to_string_lossy().into_owned(),session:"fixture".into(),turn:1,action:crate::desk::DispatchAction::Complete,phase:RunPhase::Finished,at:0,check:Some(Check{command:Some("check".into()),passed:Some(true),revision:Some(tested),committed_revision:Some(committed.clone())}),commit:Some(committed.head[..12].into()),commit_error:None,workflow_end:None,discovery_basis:None,discovery_mode:None};
        assert_eq!(verified_commit_files(&root,&run),Some(vec!["toy.html".into()]));
        let mut wrong=run.clone();wrong.phase=RunPhase::Cancelled;
        assert_eq!(verified_commit_files(&root,&wrong),None);
        fs::write(root.join("toy.html"),"changed by user").unwrap();
        assert_eq!(verified_commit_files(&root,&run),Some(vec!["toy.html".into()]));
        let artifacts=RecordedArtifacts{workspace:root.to_string_lossy().into_owned(),verified_revision:committed,changed_files:vec!["toy.html".into()],public_changed_file_count:1};
        assert_eq!(artifacts.present_files(&root),vec!["toy.html"]);
        fs::remove_file(root.join("toy.html")).unwrap();
        assert!(artifacts.present_files(&root).is_empty());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn only_real_changes_and_explicit_verification_create_observations() {
        let root =
            std::env::temp_dir().join(format!("desk-evidence-{}-{}", std::process::id(), now()));
        let ws = root.join("workspace");
        let journal = root.join("journal");
        fs::create_dir_all(&ws).unwrap();
        assert!(git(&ws, &["init", "-q"]).is_some());
        fs::write(ws.join("PROJECT_DIRECTION.md"), "Goal A").unwrap();
        let paths = vec![ws.clone()];
        assert_eq!(observe(&journal, &paths).unwrap().len(), 1);
        assert!(observe(&journal, &paths).unwrap().is_empty());
        fs::write(ws.join("PROJECT_DIRECTION.md"), "Goal B").unwrap();
        assert_eq!(observe(&journal, &paths).unwrap()[0].id, 2);
        let session = ws.join(".pi/sessions/test");
        fs::create_dir_all(&session).unwrap();
        let log = session.join("events.ndjson");
        fs::write(
            &log,
            format!(
                "{}\n",
                Event::TurnCompleted { turn_id: 1 }.to_line().unwrap()
            ),
        )
        .unwrap();
        // An ordinary finished chat isn't evidence of verification. Remove the
        // untracked harness directory from the git status (as real projects do).
        fs::write(ws.join(".git/info/exclude"), ".pi/\n").unwrap();
        assert!(snapshot(&ws).verification.is_none());
        let mut f = fs::OpenOptions::new().append(true).open(log).unwrap();
        writeln!(
            f,
            "{}",
            Event::VerificationObserved {
                turn_id: 2,
                command: "cargo test".into(),
                passed: false,
                revision: None,
                observed_at: Some(now()),
                temporary:false,
            }
            .to_line()
            .unwrap()
        )
        .unwrap();
        writeln!(
            f,
            "{}",
            Event::TurnFailed {
                turn_id: 2,
                error: "verify failed".into()
            }
            .to_line()
            .unwrap()
        )
        .unwrap();
        let next = observe(&journal, &paths).unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(
            next[0].snapshot.verification.as_ref().unwrap().terminal,
            "failed"
        );
        assert_eq!(
            next[0].snapshot.verification.as_ref().unwrap().passed,
            Some(false)
        );
        assert!(observe(&journal, &paths).unwrap().is_empty());
        assert_eq!(recent(&journal, &paths)[0].id, next[0].id);
        fs::remove_dir_all(root).unwrap();
    }
}


#[cfg(test)]
#[test]
fn same_turn_temporary_followup_does_not_shadow_first_actual_failure(){
    let root=std::env::temp_dir().join(format!("temp-attempts-{}-{}",std::process::id(),timestamp()));
    let logs=crate::desk::sessions(&root).join("fixture");
    fs::create_dir_all(&logs).unwrap();
    let revision=crate::revision::Revision{head:"exact".into(),fingerprint:"source".into(),branch:None,content_fingerprint:None};
    let events=[
        Event::VerificationObserved{turn_id:7,command:"first".into(),passed:false,revision:Some(revision.clone()),observed_at:Some(1),temporary:true},
        Event::TemporaryCheckDiagnosis{turn_id:7,first_command:"first".into(),reason:"local rationale".into(),followup_command:Some("second".into())},
        Event::VerificationObserved{turn_id:7,command:"second".into(),passed:true,revision:Some(revision),observed_at:Some(2),temporary:true},
        Event::TurnCompleted{turn_id:7},
    ];
    fs::write(logs.join("events.ndjson"),events.iter().map(|e|e.to_line().unwrap()+"\n").collect::<String>()).unwrap();
    let (ordinary,temporary)=verification(&root);assert!(ordinary.is_none());
    let temporary=temporary.unwrap();assert_eq!(temporary.passed,Some(true));assert_eq!(temporary.command.as_deref(),Some("second"));
    let first=temporary.first_attempt.as_ref().unwrap();assert_eq!(first.passed,Some(false));assert_eq!(first.command.as_deref(),Some("first"));
    assert!(!serde_json::to_string(&temporary).unwrap().contains("local rationale"));
    assert_eq!(temporary_attempts(&events,7).len(),2);
    fs::remove_dir_all(root).unwrap();
}
