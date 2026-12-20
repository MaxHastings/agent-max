//! The single project-direction document shared by the window and agent.
//!
//! `PROJECT_DIRECTION.md` is always the write target. When it is absent, the
//! historical `.pi/direction.md` can be read so older workspaces keep their
//! direction; that fallback never becomes a second writable source of truth.

use std::path::{Path, PathBuf};

pub const AUTHORITATIVE_FILE: &str = "PROJECT_DIRECTION.md";
pub const LEGACY_FILE: &str = ".pi/direction.md";

/// The document resolved for reads, and whether it is the authoritative file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionDocument {
    pub path: PathBuf,
    pub text: String,
    pub authoritative: bool,
}

/// Resolve the direction document under `root` without treating a blank or
/// unreadable authoritative file as permission to use the legacy fallback.
/// The document text is preserved byte-for-byte for the editor; consumers that
/// want a trimmed prompt can trim it themselves.
pub fn read(root: &Path) -> Option<DirectionDocument> {
    let authoritative = root.join(AUTHORITATIVE_FILE);
    match std::fs::symlink_metadata(&authoritative) {
        Ok(_) => read_at(authoritative, true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if root.join(".pi").symlink_metadata().is_ok_and(|m|m.is_dir()){read_at(root.join(LEGACY_FILE),false)}else{None}
        }
        Err(_) => None,
    }
}

fn read_at(path: PathBuf, authoritative: bool) -> Option<DirectionDocument> {
    if !path.symlink_metadata().is_ok_and(|m|m.is_file()){return None;}
    let text = std::fs::read_to_string(&path).ok()?;
    (!text.trim().is_empty()).then_some(DirectionDocument {
        path,
        text,
        authoritative,
    })
}

/// Persist the complete direction document to the authoritative path only.
pub fn write(root: &Path, text: &str) -> std::io::Result<()> {
    let expected = read_authoritative(root)?;
    write_if_unchanged(root, expected.as_deref(), text)
}

/// Read actual authoritative bytes, distinguishing missing from unreadable or symlink.
pub fn read_authoritative(root: &Path) -> std::io::Result<Option<String>> {
    let path = root.join(AUTHORITATIVE_FILE);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => std::fs::read_to_string(path).map(Some),
        Ok(_) => Err(std::io::Error::other("Direction must be a regular file")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

#[derive(Debug,Clone,PartialEq,Eq,serde::Serialize,serde::Deserialize)]
pub struct Snapshot {pub authoritative:Option<String>,pub legacy:Option<String>}
pub fn snapshot(root:&Path)->std::io::Result<Snapshot>{
    let authoritative=read_authoritative(root)?;
    let legacy=if authoritative.is_none(){
        if root.join(".pi").symlink_metadata().is_ok_and(|m|!m.is_dir()){return Err(std::io::Error::other("Invalid legacy direction directory"));}
        let path=root.join(LEGACY_FILE);
        match path.symlink_metadata(){
            Ok(m) if m.is_file()=>Some(std::fs::read_to_string(path)?),
            Ok(_)=>return Err(std::io::Error::other("Legacy direction must be a regular file")),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>None,
            Err(e)=>return Err(e),
        }
    }else{None};
    Ok(Snapshot{authoritative,legacy})
}

#[derive(Debug)]
struct DirectionConflict;
impl std::fmt::Display for DirectionConflict {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {f.write_str("Direction changed. Review again.")}
}
impl std::error::Error for DirectionConflict {}
fn conflict()->std::io::Error{std::io::Error::other(DirectionConflict)}
pub fn is_write_conflict(error:&std::io::Error)->bool{
    error.get_ref().is_some_and(|cause|cause.is::<DirectionConflict>())
}

/// Write the exact approved document atomically, rejecting an intervening edit.
pub fn write_if_unchanged(root: &Path, expected: Option<&str>, text: &str) -> std::io::Result<()> {
    let state=snapshot(root)?;
    if state.authoritative.as_deref()!=expected{return Err(conflict());}
    write_snapshot(root,&state,text)
}
pub fn write_snapshot(root:&Path,expected:&Snapshot,text:&str)->std::io::Result<()> {
    if crate::milestones::state(text)==crate::milestones::State::Invalid{return Err(std::io::Error::other("Invalid canonical roadmap; review milestone numbering, status and structure."));}
    use std::{fs, io::Write};
    let path = root.join(AUTHORITATIVE_FILE);
    let tmp = root.join(format!(".direction-write-{}-{}.tmp", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
    let _lock=crate::lease::acquire_named(root,"direction.lock")?;
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| {
        if snapshot(root)? != *expected { return Err(conflict()); }
        if let Ok(meta) = path.symlink_metadata() { file.set_permissions(meta.permissions())?; }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        if snapshot(root)? != *expected { return Err(conflict()); }
        fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}

/// Foreground pivot data is intentionally not a full arbitrary document.
#[derive(Debug,Clone,PartialEq,Eq,serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionDraft{
    #[serde(default)] pub goal:Option<String>,
    #[serde(default)] pub remaining_roadmap:Option<crate::milestones::RoadmapDraft>,
}
pub fn revise(document:&str,draft:&RevisionDraft)->Option<String>{
    let verify_bytes=|doc:&str|->Option<Option<String>>{
        Some(crate::milestones::named_section_bounds(doc,"## Verify Command").ok()?.map(|(start,end)|doc[start..end].to_owned()))
    };
    let before_verify=verify_bytes(document)?;
    let before_spec=crate::task_scope::verify_spec(document);
    crate::milestones::named_section_bounds(document,"## Goal").ok()?;
    if before_verify.is_some()&&before_spec.is_none(){return None;}
    if draft.goal.is_none()&&draft.remaining_roadmap.is_none(){return None;}
    if crate::milestones::state(document)==crate::milestones::State::Invalid{return None;}
    let mut out=document.to_owned();
    if let Some(goal)=&draft.goal{
        let goal=goal.split_whitespace().collect::<Vec<_>>().join(" ");
        if goal.is_empty()||goal.len()>12000||goal.starts_with(['#','`','~','<']){return None;}
        let section=format!("## Goal\n{goal}\n");
        out=if let Some((a,b))=crate::milestones::named_section_bounds(&out,"## Goal").ok()?{
            format!("{}{section}{}",&out[..a],&out[b..])
        }else{format!("{section}\n{out}")};
    }
    if let Some(roadmap)=&draft.remaining_roadmap{out=crate::milestones::replace_remaining(&out,roadmap)?;}
    if out==document||verify_bytes(&out)?!=before_verify||crate::task_scope::verify_spec(&out)!=before_spec||crate::milestones::state(&out)==crate::milestones::State::Invalid{return None;}
    Some(out)
}

/// Unstructured Direction has no canonical roadmap, regardless of prose length.
pub fn needs_bootstrap(text:&str)->bool{matches!(crate::milestones::state(text),crate::milestones::State::Unstructured)}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "protocol-direction-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join(".pi")).unwrap();
            Scratch(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bootstrapping_accepts_only_a_complete_ordered_roadmap() {
        let doc = "## Goal\nA small game\n## Verify Command\ncargo test\n## Milestones\n### Milestone 1 (CURRENT): Prototype\nExit criteria: playable\n### Milestone 2 (UPCOMING): Release\nExit criteria: test package";
        assert!(needs_bootstrap("A small game"));
        assert!(!needs_bootstrap(doc));
        assert!(matches!(crate::milestones::state(doc),crate::milestones::State::Ready(_)));
        assert_eq!(crate::milestones::state(&doc.replace("UPCOMING","CURRENT")),crate::milestones::State::Invalid);
    }

    #[test]
    fn authoritative_document_wins_and_is_the_only_write_target() {
        let scratch = Scratch::new("authoritative");
        std::fs::write(scratch.0.join(LEGACY_FILE), "legacy direction").unwrap();
        std::fs::write(scratch.0.join(AUTHORITATIVE_FILE), " authoritative direction \n").unwrap();

        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, " authoritative direction \n");
        assert_eq!(document.path, scratch.0.join(AUTHORITATIVE_FILE));
        assert!(document.authoritative);

        write(&scratch.0, "edited roadmap").unwrap();
        assert_eq!(std::fs::read_to_string(scratch.0.join(AUTHORITATIVE_FILE)).unwrap(), "edited roadmap");
        assert_eq!(std::fs::read_to_string(scratch.0.join(LEGACY_FILE)).unwrap(), "legacy direction");
    }

    #[test]
    fn legacy_document_is_read_only_fallback_only_when_absent() {
        let scratch = Scratch::new("fallback");
        std::fs::write(scratch.0.join(LEGACY_FILE), " legacy direction \n").unwrap();

        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, " legacy direction \n");
        assert_eq!(document.path, scratch.0.join(LEGACY_FILE));
        assert!(!document.authoritative);

        write(&scratch.0, "new authoritative direction").unwrap();
        let document = read(&scratch.0).unwrap();
        assert_eq!(document.text, "new authoritative direction");
        assert!(document.authoritative);
        assert_eq!(std::fs::read_to_string(scratch.0.join(LEGACY_FILE)).unwrap(), " legacy direction \n");
    }

    #[test]
    fn blank_authoritative_file_does_not_resurrect_legacy_direction() {
        let scratch = Scratch::new("blank");
        std::fs::write(scratch.0.join(LEGACY_FILE), "legacy direction").unwrap();
        std::fs::write(scratch.0.join(AUTHORITATIVE_FILE), " \n").unwrap();

        assert!(read(&scratch.0).is_none());
    }
    #[test]
    fn stale_legacy_and_authoritative_snapshots_are_rejected(){
        let root=std::env::temp_dir().join(format!("desk-dir-cas-{}",std::process::id()));
        std::fs::create_dir_all(root.join(".pi")).unwrap();
        std::fs::write(root.join(LEGACY_FILE),"Original").unwrap();
        let baseline=snapshot(&root).unwrap();
        std::fs::write(root.join(LEGACY_FILE),"External").unwrap();
        assert!(write_snapshot(&root,&baseline,"Old draft").is_err());
        assert!(!root.join(AUTHORITATIVE_FILE).exists());
        write_snapshot(&root,&snapshot(&root).unwrap(),"New").unwrap();
        let snapshot_before=snapshot(&root).unwrap();
        std::fs::write(root.join(AUTHORITATIVE_FILE),"New external edit").unwrap();
        assert!(write_snapshot(&root,&snapshot_before,"Old draft").is_err());
        assert_eq!(std::fs::read_to_string(root.join(AUTHORITATIVE_FILE)).unwrap(),"New external edit");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn desk_never_reads_symlinked_direction_or_legacy_parent(){
        let root=std::env::temp_dir().join(format!("desk-private-direction-{}",std::process::id()));
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(root.join("private/direction.md"),"private data").unwrap();
        std::os::unix::fs::symlink(root.join("private/direction.md"),root.join(AUTHORITATIVE_FILE)).unwrap();
        assert!(read(&root).is_none());
        assert!(snapshot(&root).is_err());
        std::fs::remove_file(root.join(AUTHORITATIVE_FILE)).unwrap();
        std::os::unix::fs::symlink(root.join("private"),root.join(".pi")).unwrap();
        assert!(read(&root).is_none());
        assert!(snapshot(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

}

#[test]
fn explicit_pivot_preserves_done_details_verify_bytes_and_unrelated_sections(){
    use crate::milestones::{RoadmapDraft,RoadmapItem,MilestoneStatus};
    let old="## Goal\nOld goal\n\n## Notes\nKeep this exact.\n\n## Milestones\n<!-- agent-max roadmap:v1 -->\n\n### Milestone 1 (DONE): Existing\nDetail: exact historical detail\nExit criteria: old check\n\n### Milestone 2 (CURRENT): Old next\nExit criteria: old\n\n### Milestone 3 (UPCOMING): Old future\nExit criteria: old\n\n## Verify Command\n<!-- agent-max: verify-sandboxed-v1 -->\n<!-- agent-max: verify-outputs-v1 [{\"path\":\"target\",\"kind\":\"directory\"}] -->\ncargo test";
    let draft=RevisionDraft{goal:Some("New agreed goal".into()),remaining_roadmap:Some(RoadmapDraft{context:"Pivot".into(),milestones:vec![RoadmapItem{title:"New outcome".into(),detail:"Actual user-visible result".into(),exit_criteria:"New result passes".into()}]})};
    let next=revise(old,&draft).unwrap();
    assert!(next.contains("## Goal\nNew agreed goal\n"));
    assert!(next.contains("## Notes\nKeep this exact.\n\n"));
    assert!(next.contains("### Milestone 1 (DONE): Existing\nDetail: exact historical detail\nExit criteria: old check\n\n"));
    assert!(!next.contains("Old next")&&!next.contains("Old future"));
    assert_eq!(next.split_once("## Verify Command").unwrap().1,old.split_once("## Verify Command").unwrap().1);
    assert_eq!(crate::task_scope::verify_spec(&next),crate::task_scope::verify_spec(old));
    let plan=crate::milestones::parse(&next);
    assert_eq!(plan.active().unwrap().number,2);
    assert_eq!(plan.milestones[0].status,MilestoneStatus::Done);
    let retired=revise(&next,&RevisionDraft{goal:None,remaining_roadmap:Some(RoadmapDraft{context:String::new(),milestones:vec![]})}).unwrap();
    assert!(matches!(crate::milestones::state(&retired),crate::milestones::State::Exhausted(_)));
    assert!(retired.contains("Detail: exact historical detail"));
    assert_eq!(crate::task_scope::verify_spec(&retired),crate::task_scope::verify_spec(old));
    assert!(revise(old,&RevisionDraft{goal:Some("## Verify Command\nmalicious".into()),remaining_roadmap:None}).is_none());
    assert!(revise(&format!("{old}\n## Verify Command\ntrue"),&draft).is_none());
}
