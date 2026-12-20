//! A standing editing authorization is exact and local, not a free-form model privilege.
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub authorization_id: String,
    pub grant_id: String,
    #[serde(default)]
    pub expected_revision: Option<crate::revision::Revision>,
    pub workspace: String,
    pub direction: String,
    pub editable_paths: Vec<String>,
}
/// Existing human-authored checks retain their trusted environment. New
/// planned checks persist exact confined output paths with their command in
/// the same Direction document, not in independent mutable permission state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyMode { Trusted, Sandboxed }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifySpec { pub command:String, pub mode:VerifyMode, pub scratch_outputs:Vec<ScratchOutput> }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum ScratchKind { File, Directory }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScratchOutput { pub path:String, pub kind:ScratchKind }
const SANDBOXED_VERIFY_MARKER:&str="<!-- agent-max: verify-sandboxed-v1 -->";
const TRUSTED_VERIFY_MARKER:&str="<!-- agent-max: verify-trusted-v1 -->";
const VERIFY_OUTPUTS_PREFIX:&str="<!-- agent-max: verify-outputs-v1 ";
pub fn valid_check_outputs(outputs:&[ScratchOutput])->bool{
    let mut seen=std::collections::BTreeSet::new();
    outputs.iter().all(|output|{
        let raw=&output.path;
        let path=Path::new(raw);
        !raw.is_empty()&&!raw.contains(['\n','\r','\0'])&&!raw.contains("-->")&&path.components().all(|c|if let Component::Normal(part)=c{
            let part=part.to_string_lossy();!part.eq_ignore_ascii_case(".git")&&!part.eq_ignore_ascii_case(".pi")&&!part.to_ascii_lowercase().starts_with(".env")&&!part.eq_ignore_ascii_case("PROJECT_DIRECTION.md")
        }else{false})&&path.components().collect::<PathBuf>().to_str()==Some(raw)&&seen.insert(raw.to_ascii_lowercase())
    })
}
pub fn verify_spec(document:&str)->Option<VerifySpec> {
    let (start,end)=crate::milestones::named_section_bounds(document,"## Verify Command").ok()??;
    let section=&document[start..end];
    let markers=section.lines().filter(|line|line.trim().starts_with("<!-- agent-max: verify-")).count();
    let mut lines=section.lines().skip(1).map(str::trim);
    let first=lines.find(|line|!line.is_empty())?;
    let (mode,first,scratch_outputs)=if first==SANDBOXED_VERIFY_MARKER{
        let second=lines.find(|line|!line.is_empty())?;
        if let Some(value)=second.strip_prefix(VERIFY_OUTPUTS_PREFIX).and_then(|s|s.strip_suffix(" -->")){
            let outputs:Vec<ScratchOutput>=serde_json::from_str(value).ok()?;
            if markers!=2||!valid_check_outputs(&outputs){return None;}
            (VerifyMode::Sandboxed,lines.find(|line|!line.is_empty())?,outputs)
        }else if markers==1{(VerifyMode::Sandboxed,second,vec![])}else{return None;}
    }else if first==TRUSTED_VERIFY_MARKER&&markers==1{(VerifyMode::Trusted,lines.find(|line|!line.is_empty())?,vec![])}
    else if markers==0{(VerifyMode::Trusted,first,vec![])}else{return None;};
    let command = if first.starts_with("```") {
        let mut command = Vec::new();
        loop {
            let line = lines.next()?;
            if line.starts_with("```") { break; }
            command.push(line);
        }
        command.join("\n")
    } else if first.starts_with('#') { return None; }
    else if let Some(inline) = first.strip_prefix('`') {
        // Inline code explicitly delimits a human-authored command.
        let (code, tail)=inline.split_once('`')?;
        if tail.trim_start().starts_with(['`',';','&','|']) {return None;}
        code.trim().to_owned()
    }else{first.to_owned()};
    (!command.is_empty()).then_some(VerifySpec{command,mode,scratch_outputs})
}
pub fn verify_command(document:&str)->Option<String>{verify_spec(document).map(|spec|spec.command)}
pub fn valid_planned_check(command:&str)->bool{
    !command.trim().is_empty()&&command==command.trim()&&!command.contains(['\n','\r','\0','`'])&&!command.starts_with('#')
}
/// Initialize only an absent section. Never replace malformed/existing
/// authority; exact old Direction prose is preserved.
pub fn append_planned_verify(document:&str,command:&str,mode:VerifyMode,scratch_outputs:&[ScratchOutput])->Option<String>{
    if !valid_planned_check(command)||!valid_check_outputs(scratch_outputs)||!matches!(crate::milestones::named_section_bounds(document,"## Verify Command"),Ok(None))||mode==VerifyMode::Trusted&&!scratch_outputs.is_empty(){return None;}
    let mut out=document.to_owned();
    if !out.is_empty()&&!out.ends_with('\n'){out.push('\n');}
    if !out.is_empty(){out.push('\n');}
    out.push_str("## Verify Command\n");
    if mode==VerifyMode::Sandboxed{
        out.push_str(&format!("{SANDBOXED_VERIFY_MARKER}\n{VERIFY_OUTPUTS_PREFIX}{} -->\n",serde_json::to_string(scratch_outputs).ok()?));
    }else{out.push_str(&format!("{TRUSTED_VERIFY_MARKER}\n"));}
    out.push_str(&format!("{command}\n"));
    (verify_spec(&out)==Some(VerifySpec{command:command.into(),mode,scratch_outputs:scratch_outputs.to_vec()})).then_some(out)
}
pub fn append_sandboxed_verify(document:&str,command:&str,scratch_outputs:&[ScratchOutput])->Option<String>{append_planned_verify(document,command,VerifyMode::Sandboxed,scratch_outputs)}
fn safe_relative(raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw);
    if raw.trim().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Use explicit, workspace-relative files or folders.".into());
    }
    let normalized:PathBuf=path.components().collect();
    if normalized.to_str()!=Some(raw.strip_suffix('/').unwrap_or(raw)){return Err("Use an exact workspace-relative path.".into());}
    if path.components().any(|c|matches!(c,Component::Normal(n) if n.to_string_lossy().starts_with('.') || n.to_string_lossy().eq_ignore_ascii_case("PROJECT_DIRECTION.md"))){
        return Err("Standing grants cannot edit project direction or hidden/private files.".into());
    }
    Ok(path.to_owned())
}
fn safe_path(root: &Path, relative: &Path) -> Result<(), String> {
    let mut current = root.to_owned();
    for c in relative.components() {
        current.push(c);
        match current.symlink_metadata() {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("Standing grant cannot follow a symbolic link.".into());
            }
            Ok(meta) if meta.is_file() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() > 1 {
                        return Err("Standing grant cannot edit a hard-linked file.".into());
                    }
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}
/// A trailing slash declares a directory subtree; all other entries
/// designate one exact file. Compare components, never lexical prefixes.
pub fn path_in_scope(allowed:&str,candidate:&str)->bool{
    let (Ok(allow),Ok(path))=(safe_relative(allowed),safe_relative(candidate))else{return false;};
    if allowed.ends_with('/') {
        path.starts_with(&allow)&&(path!=allow||candidate.ends_with('/'))
    }else{
        !candidate.ends_with('/')&&path==allow
    }
}
/// Normalize a currently existing directory to explicit subtree scope
/// before any authorization judgment. A nonexistent directory must be
/// deliberately declared with a trailing slash; existing file scopes
/// never widen merely because a later filesystem change creates a directory.
pub fn normalize_foreground_paths(root:&Path,paths:&[String])->Result<Vec<String>,String>{
    // Only an exact, sole root selector is equivalent to omitting a
    // foreground file limit. The workspace and outcome still go through
    // independent authorization. Never drop or broaden a mixed list; standing
    // scopes and path checks continue to reject every root selector.
    if paths.len()==1 && paths[0]=="." {return Ok(vec![]);}
    let mut result=Vec::new();
    for raw in paths {
        let path=safe_relative(raw)?;
        safe_path(root,&path)?;
        let mut canonical=raw.strip_suffix('/').unwrap_or(raw).to_owned();
        let directory=match root.join(&path).symlink_metadata(){
            Ok(meta) if meta.is_dir()=>true,
            Ok(_) if raw.ends_with('/')=>return Err("Editable directory scope names an existing non-directory.".into()),
            Ok(_)=>false,
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>raw.ends_with('/'),
            Err(e)=>return Err(e.to_string()),
        };
        if directory{canonical.push('/');}
        if !result.contains(&canonical){result.push(canonical);}
    }
    Ok(result)
}
pub fn validate_paths(root: &Path, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Choose at least one editable file or folder.".into());
    }
    for p in paths {
        let path = safe_relative(p)?;
        safe_path(root, &path)?;
        match root.join(&path).symlink_metadata(){
            Ok(meta) if p.ends_with('/')&&!meta.is_dir()=>return Err("Editable directory scope names an existing non-directory.".into()),
            Ok(meta) if !p.ends_with('/')&&meta.is_dir()=>return Err("Declare editable directory subtrees with a trailing slash.".into()),
            Ok(_)=>{},
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
            Err(e)=>return Err(e.to_string()),
        }
    }
    Ok(())
}
impl Scope {
    pub fn validate(&self, root: &Path) -> Result<String, String> {
        if self.authorization_id.is_empty()
            || root.canonicalize().ok().as_deref() != Some(Path::new(&self.workspace))
        {
            return Err("Standing permission is bound to another workspace.".into());
        }
        if crate::direction::read_authoritative(root)
            .map_err(|e| e.to_string())?
            .as_deref()
            != Some(self.direction.as_str())
        {
            return Err("Project Direction changed; standing permission no longer applies.".into());
        }
        validate_paths(root, &self.editable_paths)?;
        verify_command(&self.direction).ok_or("Scoped task requires a saved Verify Command.".into())
    }
    pub fn validate_authorization(&self, root: &Path) -> Result<String, String> {
        let command = self.validate(root)?;
        if !crate::desk::registered_workspace(root) {
            return Err("Workspace registration was removed.".into());
        }
        let desk = crate::desk::root().ok_or("Desk profile unavailable.")?;
        let policy: crate::desk_policy::Policy = crate::desk_policy::load(&desk, "policy.json");
        let review: crate::desk_policy::ReviewState =
            crate::desk_policy::load(&desk, "review.json");
        let active = policy.enabled
            && policy.grants.iter().any(|g| {
                g.id == self.grant_id
                    && g.workspace == self.workspace
                    && g.expected_direction.as_deref() == Some(self.direction.as_str())
                    && g.editable_paths == self.editable_paths
            })
            && review.attempts.iter().any(|r| {
                r.grant_id == self.grant_id
                    && r.approval_id == self.authorization_id
                    && r.workspace == self.workspace
            });
        if !active {
            return Err("Standing authorization was revoked or is unavailable.".into());
        }
        Ok(command)
    }
    pub fn validate_initial(&self, root: &Path, description: &str) -> Result<String, String> {
        let command = self.validate_authorization(root)?;
        let desk = crate::desk::root().ok_or("Desk profile unavailable.")?;
        let policy: crate::desk_policy::Policy = crate::desk_policy::load(&desk, "policy.json");
        let grant = policy
            .grants
            .iter()
            .find(|g| g.id == self.grant_id)
            .ok_or("Standing grant unavailable.")?;
        if grant.action == crate::desk::DispatchAction::Task
            && grant.prompt.as_deref() != Some(description)
        {
            return Err("Task differs from the exact standing prompt.".into());
        }
        if !matches!(
            grant.action,
            crate::desk::DispatchAction::Task | crate::desk::DispatchAction::Auto
        ) {
            return Err("Grant does not authorize edits.".into());
        }
        if self.expected_revision.is_none()
            || self.expected_revision != crate::revision::capture(root)
        {
            return Err("Workspace changed before this task started.".into());
        }
        Ok(command)
    }
    pub fn allows_write(&self, root: &Path, path: &str) -> Result<(), String> {
        self.validate(root)?;
        let candidate = safe_relative(path)?;
        safe_path(root, &candidate)?;
        if self.editable_paths.iter().any(|p| path_in_scope(p,path)) {
            Ok(())
        } else {
            Err("Path is outside the allowed standing edit scope.".into())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verify_command_is_one_structural_section() {
        assert_eq!(verify_command("# Example\n```md\n## Verify Command\necho fake\n```\n## Verify Command\n`cargo test`\n").as_deref(),Some("cargo test"));
        assert!(verify_command("# Example\n```md\n## Verify Command\necho fake\n```\n").is_none());
        assert!(verify_command("## Verify Command\ncargo test\n## Verify Command\necho nope").is_none());
    }
    #[test]
    fn inline_markdown_verify_command_never_executes_explanation() {
        let doc = "## Verify Command\n\n`cargo test` (single test binary, `src/lib.rs` only; no services required)\n\n## Milestones";
        assert_eq!(verify_command(doc).as_deref(), Some("cargo test"));
        assert_eq!(
            verify_command("## Verify Command\n`cargo test` ; echo not-part-of-command"),
            None
        );
        assert_eq!(
            verify_command("## Verify Command\n`cargo test` `cargo fmt`"),
            None
        );
        assert_eq!(verify_command("## Verify Command\n```sh\ncargo test"), None);
        assert_eq!(
            verify_command("## Verify Command\n```sh\ncargo test\n```\nOther prose").as_deref(),
            Some("cargo test")
        );
        assert_eq!(verify_command("## Verify Command\n`cargo test"), None);
    }
    #[test]
    fn folder_scope_is_component_bounded_and_file_scope_never_expands(){
        assert!(path_in_scope("src/","src/child.rs"));
        assert!(path_in_scope("src/","src/subdir/"));
        assert!(path_in_scope("src/","src/"));
        for path in ["src","src-other/child.rs","src/../child.rs","src/.hidden","src/PROJECT_DIRECTION.md"]{assert!(!path_in_scope("src/",path));}
        assert!(path_in_scope("src/file","src/file"));
        assert!(!path_in_scope("src/file","src/file/"));
        assert!(!path_in_scope("src/file","src/file/child"));
    }
    #[test]
    fn sole_foreground_root_means_no_extra_path_restriction_but_never_a_standing_scope() {
        let root = std::env::current_dir().unwrap();
        assert_eq!(normalize_foreground_paths(&root,&[".".into()]).unwrap(), Vec::<String>::new());
        assert!(normalize_foreground_paths(&root,&[".".into(),"src/lib.rs".into()]).is_err());
        assert!(normalize_foreground_paths(&root,&["./".into()]).is_err());
        assert!(normalize_foreground_paths(&root,&["../".into()]).is_err());
        assert!(validate_paths(&root,&[".".into()]).is_err());
        assert!(!path_in_scope(".","src/lib.rs"));
    }
    #[test]
    fn scoped_paths_cannot_escape_or_edit_direction() {
        let root = std::env::temp_dir().join(format!("desk-scope-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let direction = "## Verify Command\ntrue\n";
        std::fs::write(root.join("PROJECT_DIRECTION.md"), direction).unwrap();
        let root = root.canonicalize().unwrap();
        assert_eq!(normalize_foreground_paths(&root,&["src".into()]).unwrap(),vec!["src/"]);
        assert_eq!(normalize_foreground_paths(&root,&["src/".into()]).unwrap(),vec!["src/"]);
        assert_eq!(normalize_foreground_paths(&root,&["new/".into()]).unwrap(),vec!["new/"]);
        assert_eq!(normalize_foreground_paths(&root,&["new".into()]).unwrap(),vec!["new"]);
        assert!(normalize_foreground_paths(&root,&["src/./a".into()]).is_err());
        assert!(validate_paths(&root,&["src".into()]).is_err(),"pinned file scope never becomes a new subtree");
        let scope = Scope {
            authorization_id: "approval".into(),
            grant_id: "grant".into(),
            expected_revision: None,
            workspace: root.display().to_string(),
            direction: direction.into(),
            editable_paths: vec!["src/".into()],
        };
        assert!(scope.allows_write(&root, "src/main.rs").is_ok());
        assert!(scope.allows_write(&root, "README.md").is_err());
        assert!(
            scope
                .allows_write(&root, "src/../PROJECT_DIRECTION.md")
                .is_err()
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/tmp", root.join("src/escape")).unwrap();
            assert!(scope.allows_write(&root, "src/escape/file").is_err());
        }
        std::fs::write(root.join("PROJECT_DIRECTION.md"), "changed").unwrap();
        assert!(scope.validate(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn planned_verification_preserves_prose_and_cannot_escalate_or_overwrite(){
    let original="## Goal\nA small app\n";
    let saved=append_sandboxed_verify(original,"cargo test --offline",&[ScratchOutput{path:"target".into(),kind:ScratchKind::Directory}]).unwrap();
    assert!(saved.starts_with(original));
    assert_eq!(verify_spec(&saved),Some(VerifySpec{command:"cargo test --offline".into(),mode:VerifyMode::Sandboxed,scratch_outputs:vec![ScratchOutput{path:"target".into(),kind:ScratchKind::Directory}]}));
    assert_eq!(verify_spec("## Verify Command\ncargo test\n").unwrap().mode,VerifyMode::Trusted);
    assert!(append_sandboxed_verify(&saved,"anything else",&[]).is_none());
    assert!(append_sandboxed_verify("## Verify Command\n","cargo test",&[]).is_none());
    assert!(append_sandboxed_verify(original,"echo okay\n## Goal",&[]).is_none());
    assert!(verify_spec("## Verify Command\ncargo test\n<!-- agent-max: verify-sandboxed-v1 -->").is_none());
    assert!(verify_spec("## Verify Command\n<!-- agent-max: verify-sandboxed-v2 -->\ncargo test").is_none());
    assert!(verify_spec("## Verify Command\n<!-- agent-max: verify-sandboxed-v1 -->\n<!-- agent-max: verify-sandboxed-v1 -->\ncargo test").is_none());
}
