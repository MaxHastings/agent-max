//! Desk workspace identity and no-op proposal validation shared by the worker and GUI.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn root() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".pi/desk"))
}

pub fn is_desk(path: &Path) -> bool {
    root()
        .and_then(|root| root.canonicalize().ok())
        .is_some_and(|root| path.canonicalize().ok() == Some(root))
}

pub fn sessions(path: &Path) -> PathBuf {
    if is_desk(path) {
        path.join("sessions")
    } else {
        path.join(".pi/sessions")
    }
}

pub fn workspace_identity(path: &Path) -> std::io::Result<PathBuf> {
    let root = path.canonicalize()?;
    if is_desk(&root) {
        return Ok(root);
    }
    let result = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&root)
        .output();
    if let Ok(out) = result {
        if out.status.success() {
            if let Ok(path) = String::from_utf8(out.stdout) {
                return PathBuf::from(path.trim()).canonicalize();
            }
        }
    }
    Ok(root)
}
pub fn is_agent_max_workspace(path: &Path) -> bool {
    if !known_workspaces().contains(&path.to_owned()) {
        return false;
    }
    let remote = std::process::Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(path)
        .output();
    remote
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .is_some_and(|url| {
            matches!(
                url.trim(),
                "https://github.com/MaxHastings/agent-max.git"
                    | "https://github.com/MaxHastings/agent-max"
                    | "git@github.com:MaxHastings/agent-max.git"
            ) && path.join("scripts/bundle-macos.sh").is_file()
                && path.join("crates/gui/Cargo.toml").is_file()
        })
}
pub fn registered_workspace(path: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    let list: Vec<String> =
        std::fs::read_to_string(PathBuf::from(home).join(".pi/workspaces.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
    list.iter()
        .any(|p| PathBuf::from(p).canonicalize().ok().as_deref() == Some(path))
}
pub fn known_workspaces() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path = PathBuf::from(home).join(".pi/workspaces.json");
    let list: Vec<String> = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut paths = Vec::new();
    for path in list {
        if let Ok(path) = workspace_identity(Path::new(&path)) {
            if path.is_dir()
                && !is_desk(&path)
                && !paths.contains(&path)
                && std::env::var_os("HOME")
                    .and_then(|h| PathBuf::from(h).canonicalize().ok())
                    .as_ref()
                    != Some(&path)
            {
                paths.push(path);
            }
        }
    }
    paths
}

/// Metadata-only identity of an existing directory, pinned through host registration.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExistingWorkspace {pub path:String,pub device:u64,pub inode:u64}
pub fn existing_workspace(path:&Path)->Result<ExistingWorkspace,String>{
    let home=std::env::var_os("HOME").and_then(|p|PathBuf::from(p).canonicalize().ok()).ok_or("Home unavailable")?;
    existing_workspace_for_home(&home,path)
}
pub fn existing_workspace_for_home(home:&Path,path:&Path)->Result<ExistingWorkspace,String>{
    let identity=existing_workspace_metadata(home,path)?;
    if workspace_identity(path).ok().as_deref()!=Some(path){return Err("Choose the exact outer project root, not a subfolder of a Git project.".into());}
    Ok(identity)
}
fn existing_workspace_metadata(home:&Path,path:&Path)->Result<ExistingWorkspace,String>{
    use std::path::Component;
    if !path.is_absolute()||path.components().any(|c|matches!(c,Component::ParentDir|Component::CurDir)){return Err("Use an exact absolute project folder path.".into());}
    let canonical=path.canonicalize().map_err(|_|"Existing project folder unavailable")?;
    if canonical!=path||!canonical.is_dir()||canonical==home||is_desk(&canonical)||home.starts_with(&canonical)
        ||canonical==home.join("Documents")||canonical==home.join("Desktop")
        ||!canonical.starts_with(home)&&(!canonical.starts_with("/Volumes")||canonical.strip_prefix("/Volumes").is_ok_and(|p|p.components().count()<2))
        ||canonical.starts_with(home.join("Library"))
        ||canonical.components().any(|c|matches!(c,Component::Normal(part) if part.to_string_lossy().starts_with('.')&&part!="."))
    {return Err("Choose the actual visible local project folder, not a symbolic alias, home, system, or generic folder.".into());}
    let meta=canonical.symlink_metadata().map_err(|e|e.to_string())?;
    if !meta.is_dir(){return Err("Project folder identity changed".into());}
    #[cfg(unix)] {use std::os::unix::fs::MetadataExt;Ok(ExistingWorkspace{path:canonical.to_string_lossy().into_owned(),device:meta.dev(),inode:meta.ino()})}
    #[cfg(not(unix))] {let _=meta;Err("Existing workspace identity unavailable on this platform".into())}
}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct ProjectLookup {pub candidates:Vec<ExistingWorkspace>,pub truncated:bool,#[serde(default)] pub checked_roots:Vec<String>,#[serde(default)] pub max_depth:usize,#[serde(default)] pub by_description:bool}
/// Local session receipt, never replayed as raw provider context.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct ProjectLookupReceipt {pub id:String,pub lookup:ProjectLookup,#[serde(default)] pub changed:Vec<String>}
impl ProjectLookupReceipt{
    pub fn candidate_id(&self,index:usize)->String{format!("{}:{}",self.id,index+1)}
    pub fn candidate(&self,id:&str)->Option<&ExistingWorkspace>{
        self.lookup.candidates.iter().enumerate().find_map(|(i,c)|(self.candidate_id(i)==id).then_some(c))
    }
    pub fn compact(&self)->Value{
        json!({"lookup_id":self.id,"candidates":self.lookup.candidates.iter().enumerate().map(|(i,c)|compact_project_candidate(&c.path,&self.candidate_id(i))).collect::<Vec<_>>(),
            "changed_candidates":self.changed,"incomplete":self.lookup.truncated,"checked_roots":self.lookup.checked_roots,"max_depth":self.lookup.max_depth})
    }
}
/// Minimal labels disambiguate ordinary projects without replaying raw paths.
pub fn compact_project_candidate(path:&str,id:&str)->Value{
    let path=Path::new(path);
    let root=if path.components().any(|c|c.as_os_str()=="Desktop"){"Desktop"}else if path.components().any(|c|c.as_os_str()=="Documents"){"Documents"}else{"other"};
    json!({"candidate_id":id,"name":path.file_name().and_then(|name|name.to_str()),"root":root})
}
/// Search only visible directory names under the ordinary user project roots.
/// No file contents, remote URLs, Git config or arbitrary path search is exposed.
pub fn find_projects(query:&str)->Result<ProjectLookup,String>{
    let home=std::env::var_os("HOME").and_then(|p|PathBuf::from(p).canonicalize().ok()).ok_or("Home unavailable")?;
    find_projects_in(&home,query)
}
fn find_projects_in(home:&Path,query:&str)->Result<ProjectLookup,String>{
    project_lookup_in(home,query,false)
}
/// A separate read-only search lane. It can suggest candidates, never authorize
/// registration or treat a description as an exact project identity.
pub fn find_projects_by_description(query:&str)->Result<ProjectLookup,String>{
    let home=std::env::var_os("HOME").and_then(|p|PathBuf::from(p).canonicalize().ok()).ok_or("Home unavailable")?;
    project_lookup_in(&home,query,true)
}
fn project_words(text:&str)->impl Iterator<Item=&str>{
    text.split(|c:char|!c.is_alphanumeric()).filter(|w|!w.is_empty())
}
fn project_lookup_in(home:&Path,query:&str,description:bool)->Result<ProjectLookup,String>{
    let query=query.trim().to_lowercase();
    if query.is_empty()||query.len()>120||query.chars().any(|c|c=='/'||c as u32==92||c.is_control()){return Err("Search for a project name or clues, not a path or glob.".into());}
    let terms:std::collections::BTreeSet<_>=project_words(&query).collect();
    if description&&(!(2..=6).contains(&terms.len())||terms.iter().any(|s|s.len()<2)){
        return Err("Search by two to six distinct project clues.".into());
    }
    let mut candidates=vec![];let mut scanned=0usize;let mut descriptions=0usize;let mut truncated=false;
    let mut checked_roots=vec![];let mut pending=vec![];
    for name in ["Documents","Desktop"]{
        let root=home.join(name);
        match root.symlink_metadata(){Ok(m) if m.is_dir()=>{checked_roots.push(name.to_owned());pending.push((root,0));},Err(e) if e.kind()==std::io::ErrorKind::NotFound=>(),_=>truncated=true}
    }
    while let Some((folder,depth))=pending.pop(){
        if !folder.symlink_metadata().is_ok_and(|m|m.is_dir())||folder.canonicalize().ok().as_ref()!=Some(&folder){truncated=true;continue;}
        let Ok(entries)=std::fs::read_dir(&folder)else{truncated=true;continue;};
        let mut dirs=vec![];
        for entry in entries{
            scanned+=1;
            if scanned>4000{truncated=true;break;}
            let Ok(entry)=entry else{truncated=true;continue;};
            let Ok(kind)=entry.file_type()else{truncated=true;continue;};
            if !kind.is_dir(){continue;}
            let Some(name)=entry.file_name().to_str().map(str::to_owned)else{truncated=true;continue;};
            if name.starts_with('.')||matches!(name.as_str(),"target"|"node_modules"|"vendor"|"build"|"dist"|"Library"|"Applications"|"DerivedData"|"Pods"){continue;}
            let path=entry.path();
            if !path.symlink_metadata().is_ok_and(|m|m.is_dir())||path.canonicalize().ok().as_ref()!=Some(&path){truncated=true;continue;}
            let name_lower=name.to_lowercase();
            let repo=path.join(".git").symlink_metadata();
            let eligible_repo=repo.as_ref().is_ok_and(|m|m.file_type().is_dir()||m.file_type().is_file());
            let matched=if !description{name_lower.contains(&query)}else if !eligible_repo{false}else if descriptions>=128{truncated=true;false}else{
                use std::io::Read;
                descriptions+=1;
                let mut words=name_lower.clone();
                for filename in ["README.md","README","PROJECT_DIRECTION.md"] {
                    let file=path.join(filename);
                    match file.symlink_metadata(){
                        Ok(meta) if meta.file_type().is_file()&&file.canonicalize().ok().as_ref()==Some(&file)=>{
                            let mut bytes=Vec::new();
                            match std::fs::File::open(&file).and_then(|f|f.take(4097).read_to_end(&mut bytes)){
                                Ok(n)=>{if n>4096{truncated=true;bytes.truncate(4096);} words.push(' ');words.push_str(&String::from_utf8_lossy(&bytes).to_lowercase());}
                                Err(_)=>truncated=true,
                            }
                        }
                        Ok(_)=>truncated=true,
                        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>(),
                        Err(_)=>truncated=true,
                    }
                }
                let available:std::collections::BTreeSet<_>=project_words(&words).collect();
                terms.is_subset(&available)
            };
            if matched{
                if let Ok(candidate)=existing_workspace_metadata(home,&path){
                    if candidates.len()>=20{truncated=true;break;}
                    candidates.push(candidate);
                }else{truncated=true;}
            }
            // A project root can contain nested projects, but do not enumerate
            // its potentially huge source tree during a name lookup.
            match repo{
                Ok(_)=>(), // exact repo root is a deliberate bounded leaf
                Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{
                    if depth<3{dirs.push((path,depth+1));}
                    else{match std::fs::read_dir(&path){Ok(mut children)=>if children.next().is_some(){truncated=true;},Err(_)=>truncated=true}}
                },
                Err(_)=>truncated=true,
            }
        }
        if scanned>4000||candidates.len()>=20{truncated=true;break;}
        dirs.sort_by(|a,b|b.0.cmp(&a.0));pending.extend(dirs);
    }
    candidates.sort_by_key(|p|(!Path::new(&p.path).file_name().is_some_and(|n|n.to_string_lossy().to_lowercase()==query),p.path.clone()));
    candidates.dedup_by(|a,b|a.path==b.path);
    Ok(ProjectLookup{candidates,truncated,checked_roots,max_depth:4,by_description:description})
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchAction {
    Build,
    Maintain,
    Task,
    Auto,
    Verify,
    Complete,
}

impl DispatchAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Maintain => "Maintain",
            Self::Task => "Task",
            Self::Auto => "Auto",
            Self::Verify => "Verify",
            Self::Complete => "Complete project",
        }
    }
}

/// Exact distinction between ordinary behavior testing, reusing saved
/// user-approved verification, and a literal human command. Legacy is only
/// for reading old journal records and cannot dispatch a fresh check.
#[derive(Debug,Clone,Copy,Default,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub enum VerificationMode { #[default] Legacy, Behavior, Saved, ExactCommand }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Proposal {
    RegisterWorkspace {workspace:String,identity:ExistingWorkspace},
    VerifyWorkspace {workspace:String,basis:Box<crate::action_history::DiscoveryBasis>,#[serde(default)] check_mode:VerificationMode,focus:Option<String>,#[serde(default)] exact_command:Option<String>},
    CreateWorkspace {
        workspace: String,
        direction: String,
        start_build: bool,
    },
    Direction {
        workspace: String,
        content: String,
        summary: String,
        expected: Option<String>,
        #[serde(default)]
        expected_legacy: Option<String>,
    },
    SelfUpdate {
        workspace: String,
        expected_revision: crate::revision::Revision,
    },
    Dispatch {
        workspace: String,
        action: DispatchAction,
        prompt: Option<String>,
        #[serde(default)]
        expected_direction: Option<String>,
        #[serde(default)]
        expected_revision: Option<crate::revision::Revision>,
    },
}

impl Proposal {
    pub fn workspace(&self) -> &str {
        match self {
            Self::CreateWorkspace { workspace, .. }
            | Self::RegisterWorkspace {workspace,..}
            | Self::VerifyWorkspace {workspace,..}
            | Self::Direction { workspace, .. }
            | Self::Dispatch { workspace, .. }
            | Self::SelfUpdate { workspace, .. } => workspace,
        }
    }

    /// Revalidate the exact canonical target when the human approves.
    pub fn target(&self) -> Result<PathBuf, String> {
        let path = PathBuf::from(self.workspace());
        if let Self::RegisterWorkspace{identity,..}=self{
            return (existing_workspace(&path).as_ref()==Ok(identity)).then_some(path).ok_or_else(||"Existing folder changed before registration.".into());
        }
        if matches!(self, Self::CreateWorkspace { .. }) {
            let name = path
                .file_name()
                .and_then(|p| p.to_str())
                .ok_or("Invalid workspace name")?;
            let candidate = new_workspace_target(name)?;
            return (candidate == path)
                .then_some(candidate)
                .ok_or_else(|| "Workspace destination changed. Review again.".into());
        }
        if known_workspaces().contains(&path) {
            Ok(path)
        } else {
            Err("Workspace is no longer known to Desk. Review again.".into())
        }
    }
    pub fn verification_mode_valid(&self)->bool{
        let Self::VerifyWorkspace{basis,check_mode,focus,exact_command,..}=self else{return false;};
        match check_mode{
            VerificationMode::Legacy=>false,
            VerificationMode::Behavior=>focus.as_ref().is_some_and(|s|!s.trim().is_empty())&&exact_command.is_none(),
            VerificationMode::Saved=>focus.is_none()&&exact_command.is_none()&&basis.direction.authoritative.as_deref().and_then(crate::task_scope::verify_spec).is_some(),
            VerificationMode::ExactCommand=>focus.is_none()&&exact_command.as_ref().is_some_and(|s|!s.trim().is_empty()&&s.len()<=32768&&!s.contains('\0')),
        }
    }
    pub fn validate_dispatch(&self, path: &Path) -> Result<(), String> {
        if let Self::VerifyWorkspace{basis,..}=self{
            if !self.verification_mode_valid(){return Err("Verification mode is missing, incompatible, or its saved check is unavailable. A fresh explicit check is required.".into());}
            if !basis.current(path){return Err("Verification source or Direction changed since the exact request.".into());}
        }
        if let Self::SelfUpdate {
            expected_revision, ..
        } = self
        {
            if !is_agent_max_workspace(path)
                || crate::revision::capture(path).as_ref() != Some(expected_revision)
            {
                return Err("Source changed or is not the Agent Max workspace.".into());
            }
        }
        if let Self::Dispatch {
            action,
            expected_direction,
            expected_revision,
            ..
        } = self
        {
            if matches!(action, DispatchAction::Task | DispatchAction::Auto | DispatchAction::Verify | DispatchAction::Complete)
                && (crate::direction::read_authoritative(path).map_err(|e| e.to_string())?
                    != *expected_direction
                    || crate::revision::capture(path) != *expected_revision)
            {
                return Err(
                    "Workspace or Direction changed since this proposal. Review again.".into(),
                );
            }
        }
        Ok(())
    }
}

/// A new workspace is always an immediate child of the actual Documents folder.
/// The proposal contains the absolute, canonical destination the operator sees.
pub fn new_workspace_target(name: &str) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("No home directory")?;
    new_workspace_target_in(&home, name)
}
fn new_workspace_target_in(home: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name != name.trim()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err("Choose a single visible folder name without path separators.".into());
    }
    let docs = home.join("Documents");
    if !docs.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Documents must be an existing real folder.".into());
    }
    let docs = docs.canonicalize().map_err(|_| "Documents unavailable")?;
    let path = docs.join(name);
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
        _ => Err("That workspace destination already exists. Choose a different name or open it manually.".into()),
    }
}
/// Fixed filesystem bootstrap; no shell, no overwrite, no automatic deletion.
/// If bootstrap fails after mkdir, leave the folder for explicit recovery.
pub fn create_workspace(proposal: &Proposal) -> Result<PathBuf, String> {
    let Proposal::CreateWorkspace { direction, .. } = proposal else {
        return Err("Not a workspace creation proposal".into());
    };
    if direction.trim().is_empty() {
        return Err("An initial project direction is required.".into());
    }
    let target = proposal.target()?;
    bootstrap_new_workspace(&target, direction)?;
    Ok(target)
}
fn bootstrap_new_workspace(target: &Path, direction: &str) -> Result<(), String> {
    std::fs::create_dir(target)
        .map_err(|e| format!("Could not exclusively create workspace: {e}"))?;
    let init = std::process::Command::new("git")
        .args(["init", "--quiet", "--initial-branch=main", "--template="])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .current_dir(target)
        .output();
    if !init.is_ok_and(|out| out.status.success()) {
        return Err(format!(
            "Folder created at {}; Git initialization failed. Open it manually to recover.",
            target.display()
        ));
    }
    crate::direction::write_snapshot(
        target,
        &crate::direction::Snapshot {
            authoritative: None,
            legacy: None,
        },
        direction,
    )
    .map_err(|e| {
        format!(
            "Git folder created at {}; Direction was not saved: {e}. Open it manually to recover.",
            target.display()
        )
    })?;
    // Agent Max metadata is local to this checkout, not a project-owned file.
    // New scaffolds therefore start with no preexisting .gitignore to adopt.
    let info=target.join(".git/info");
    std::fs::create_dir(&info).map_err(|e|format!("Git workspace created, but local metadata directory failed: {e}"))?;
    let ignore = info.join("exclude");
    use std::io::Write;
    std::fs::OpenOptions::new().write(true).create_new(true).open(ignore).and_then(|mut f|f.write_all(b"/.pi/\n"))
        .map_err(|e|format!("Workspace and Direction created at {}; could not save the local Git exclusion: {e}. Open it manually to recover.",target.display()))?;
    Ok(())
}

pub fn reaction_emoji(args:&Value)->Option<&str>{
    let emoji=args["emoji"].as_str()?;
    matches!(emoji,"👍"|"❤️"|"😂"|"🎉"|"🙌"|"🙂").then_some(emoji)
}

pub fn tool_specs() -> Vec<Value> {
    let workspace = json!({"type":"string","description":"Exact absolute workspace path from the observed status list."});
    vec![
        json!({"type":"function","function":{"name":"workspace_status","description":"Inspect current runtime and compact registered workspace facts when the user asks about projects or needs a target; not needed for ordinary conversation.","parameters":{"type":"object","properties":{},"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"source_workspace","description":"List safe Git-visible filenames and actual dirty state, or read/search/diff only content-eligible source in a known workspace without approval or editing. Filtered search is not an exhaustive filesystem inventory. Use for recent code or concrete diagnosis. Source is limited to the workspace's configured Builder provider; use investigate_workspace if Desk uses another provider.","parameters":{"type":"object","properties":{"workspace":workspace,"operation":{"type":"string","enum":["list","search","read","changes","diff"]},"path":{"type":"string"},"pattern":{"type":"string","description":"Substring or exact identifier when symbol is true."},"symbol":{"type":"boolean","description":"Match case-sensitive whole identifier boundaries; lexical hits include comments and strings."},"start_line":{"type":"integer"},"end_line":{"type":"integer"},"scope":{"type":"string","enum":["worktree","recent"]}},"required":["workspace","operation"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"investigate_workspace","description":"Ask one fresh, independent read-only source investigator using the known workspace's Builder provider. Returns grounded findings and citations in this conversation, no task/approval, writes or commands. Use for broad investigations or cross-provider source privacy.","parameters":{"type":"object","properties":{"workspace":workspace,"question":{"type":"string"}},"required":["workspace","question"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"react","description":"Acknowledge the current user's message with one emoji instead of a text reply, only when that is the complete conversational response (e.g. thanks or a joke). Never use to approve, confirm work, answer a question, or substitute for a needed reply. Use as the only tool call.","parameters":{"type":"object","properties":{"emoji":{"type":"string","enum":["👍","❤️","😂","🎉","🙌","🙂"]}},"required":["emoji"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_create","description":"Suggest a NEW project folder for explicit review only. This proposal does not create anything.","parameters":{"type":"object","properties":{"name":{"type":"string","description":"Single new folder name, not a path"},"direction":{"type":"string","description":"Exact initial PROJECT_DIRECTION.md, concise goal; include a Verify Command only when known, not invented"},"start_build":{"type":"boolean","description":"Whether to immediately begin read-only Build discovery after approval"}},"required":["name","direction","start_build"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_self_update","description":"Propose preparing a verified candidate of Agent Max from the known Agent Max source workspace. Does not build, replace or restart anything. The operator must approve the candidate build and explicitly install the verified result.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"workspace_history","description":"Read recent distinct historical observations, decisions and actual runs. Page with next_offset; evidence_id retrieves an original observation, proposal_id retrieves original action transitions.","parameters":{"type":"object","properties":{"workspace":workspace,"evidence_id":{"type":"integer"},"proposal_id":{"type":"string"},"offset":{"type":"integer","description":"Page offset (default 0)."}},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"inspect_workspace","description":"Read only the current Git facts, direction and actual historical verification evidence of a known workspace. No source files, secrets, edits or commands.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_direction_update","description":"Propose replacement PROJECT_DIRECTION.md for a known workspace. Does not write it. Human approval comes first.","parameters":{"type":"object","properties":{"workspace":workspace,"content":{"type":"string","description":"Exact complete replacement document"},"summary":{"type":"string","description":"Why the direction should change"}},"required":["workspace","content","summary"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_dispatch","description":"Suggest a workspace dispatch for explicit review or an existing preconfigured standing grant. Auto requires an agreed CURRENT milestone.","parameters":{"type":"object","properties":{"workspace":workspace,"action":{"type":"string","enum":["build","maintain","task","auto"]},"prompt":{"type":"string","description":"Optional focus; required for task, omit for Auto"}},"required":["workspace","action"],"additionalProperties":false}}}),
    ]
}

/// Exact work observed by the native host when the human sent a Desk turn.
/// A delayed Stop may not cancel a replacement job.
#[derive(Clone,Debug,serde::Serialize,serde::Deserialize,PartialEq,Eq)]
pub struct ActiveWork{
    pub workspace:String,
    pub session:Option<String>,
    pub turn:Option<u64>,
    pub auto_id:Option<String>,
}
#[derive(Clone,Debug,serde::Serialize,serde::Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub struct ChoiceAnswer {pub question:usize,pub option:usize}
/// A conversation-only semantic assessment is evidence about the actual
/// human turn, never a standing grant or the exact effect authorization.
#[derive(Clone,Copy,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub enum SpeechAct { Act, Inspect, Discuss, Unclear }
/// Actual read coverage, not semantic proof of every source conclusion.
#[derive(Clone,Copy,Debug,Default,Serialize,Deserialize,PartialEq,Eq,PartialOrd,Ord)]
#[serde(rename_all="snake_case")]
pub enum EvidenceKind { #[default] Project, State, Source, Files, History }
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceNeed {pub workspace:String,pub kind:EvidenceKind}
/// Legacy holds remain conservative. Fresh turn-only discussion and
/// ambiguous project references are not durable thread-wide restrictions.
#[derive(Clone,Copy,Debug,Default,Serialize,Deserialize,PartialEq,Eq,PartialOrd,Ord)]
#[serde(rename_all="snake_case")]
pub enum HoldScope { #[default] Legacy, Thread, Project, Turn }
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq,PartialOrd,Ord)]
#[serde(deny_unknown_fields)]
pub struct ConversationHold {pub source_turn:u64,pub workspace:Option<String>,#[serde(default)] pub scope:HoldScope}
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationAssessment {pub intent:SpeechAct,pub holds:Vec<ConversationHold>,pub lift_for:Vec<String>,#[serde(default)] pub evidence_for:Vec<String>,#[serde(default)] pub action_for:Vec<String>,#[serde(default)] pub evidence_needs:Vec<EvidenceNeed>,#[serde(default)] pub portfolio_status:bool,#[serde(default)] pub readback:bool,#[serde(default)] pub planning_for:Vec<String>,#[serde(default)] pub lookup_for:Vec<String>,#[serde(default)] pub lookup_receipts:bool,#[serde(default)] pub verify_for:Vec<String>,#[serde(default)] pub single_verification_request:bool,#[serde(default)] pub register_for:Vec<String>,#[serde(default)] pub stop_for:Vec<String>,#[serde(default,skip_serializing_if="Option::is_none")] pub reply:Option<String>,#[serde(default,skip_serializing_if="Option::is_none")] pub reaction:Option<String>}

/// One native effect protocol for every foreground action. The model never
/// receives or supplies invocation identity; only the native caller does.
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(tag="kind",rename_all="snake_case")]
pub enum ForegroundEffect {
    Proposal { proposal: Box<Proposal>, #[serde(default)] editable_paths:Vec<String>, #[serde(default)] start_objective:Option<String>, #[serde(default)] bounded_outcome:bool, #[serde(default)] continuation:Option<Box<crate::recovery::ForegroundContinuation>>, #[serde(default)] observed_active_job:Option<String> },
    Stop { active_work: ActiveWork },
    Answer { job_id:String, answers:Vec<ChoiceAnswer> },
    Roadmap {job_id:String},
    Task {job_id:String},
    Advance {job_id:String},
    AppendMilestone {workspace:String,title:String,exit_criteria:String,expected:crate::direction::Snapshot},
    ReviseDirection {workspace:String,draft:crate::direction::RevisionDraft,expected:crate::direction::Snapshot},
}
pub fn host_deadline_ms()->u64{
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64
}
pub const HOST_ACTION_WAIT_MS:u64=10_000;

/// Interactive contracts describe an actual narrowly scoped request; scheduled
/// reviews keep the proposal contracts. Both share the same validated effect.
pub fn foreground_specs(mut specs:Vec<Value>)->Vec<Value>{
    specs.retain(|s| !matches!(s["function"]["name"].as_str(),Some("propose_direction_update"|"propose_self_update"|"react")));
    for spec in &mut specs{
        let function=&mut spec["function"];
        match function["name"].as_str(){
            Some("propose_workspace_create")=>{
                function["name"]=json!("create_workspace");
                function["description"]=json!("Create a NEW empty folder and register a workspace with the user's durable project purpose. Plain setup never starts implementation. Use only when the human requested creation and selected a project idea. If the human asks to make or build the actual project, include the exact desired outcome in objective to start its durable scoped workflow after creation; omit for brainstorming, setup-only, or not-yet-coding requests. The host validates the local effect.");
                function["parameters"]["properties"].as_object_mut().unwrap().remove("start_build");
                function["parameters"]["properties"]["direction"]=json!({"type":"string","description":"Concise durable project purpose: what this project is for. Keep mutable implementation choices and detailed acceptance criteria in the immediate objective, not duplicated in the saved Direction."});
                function["parameters"]["properties"]["objective"]=json!({"type":"string","description":"Optional exact requested project outcome when the human asks for actual implementation now. Omit for ordinary setup or idea discussion."});
                function["parameters"]["properties"]["whole_roadmap"]=json!({"type":"boolean","description":"Only true when the human explicitly requests a multi-milestone project roadmap to be completed."});
                function["parameters"]["required"]=json!(["name","direction"]);
            },
            Some("propose_workspace_dispatch")=>{
                *function=json!({"name":"work_on_project","description":"Carry out the human’s requested concrete project outcome, from inspecting the workspace through implementation, verification and a durable result. All ordinary fixes, features and builds use this one operation. It owns the work; no need to ask for approval of routine plans. A new concrete request can continue an exact interrupted task with its retained owned edits; the host rejects conflicts or unknown ownership. Do not use for brainstorming, status, or a request to explore without changes. Use the exact registered workspace and agreed outcome, including constraints. Only set whole_roadmap when the human explicitly asks to complete the whole existing project roadmap; otherwise work stops at the requested outcome.","parameters":{"type":"object","properties":{"workspace":{"type":"string","description":"Exact registered workspace path"},"outcome":{"type":"string","description":"Requested user-visible result and agreed constraints"},"editable_paths":{"type":"array","items":{"type":"string"},"description":"Optional exact workspace-relative files or directory subtrees. An existing directory is a subtree; use trailing / to name a new directory subtree. Omit for workspace-local work."},"whole_roadmap":{"type":"boolean","description":"Only true when asked to complete the whole existing project roadmap."}},"required":["workspace","outcome"],"additionalProperties":false}});
            },
            _=>{}
        }
    }
    specs.push(json!({"type":"function","function":{"name":"plan_project","description":"Start a NEW separate read-only strategic planning job ONLY when the human explicitly requests making a new or revised plan; never use to explain an existing plan, design, progress or current work. Choose roadmap for project direction and review for assessing existing work or maintenance, even if no roadmap exists. For requested concrete work use work_on_project instead.","parameters":{"type":"object","properties":{"workspace":{"type":"string"},"focus":{"type":"string"},"purpose":{"type":"string","enum":["roadmap","review"]}},"required":["workspace"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"find_project","description":"Find an existing folder in Documents/Desktop. Default mode name searches folder names; omit name to retrieve historical choices only. For an explicit request to locate an existing but unnamed project, use mode description and put two to six distinctive user-supplied clue words in name. This searches bounded project metadata and returns possible folders, not project identity or file contents. Description searches cannot register. Set register_if_unique=true only for an explicit request to find and add an exact named folder; the host independently validates uniqueness and authorization.","parameters":{"type":"object","properties":{"name":{"type":"string"},"mode":{"type":"string","enum":["name","description"],"default":"name"},"register_if_unique":{"type":"boolean","default":false}},"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"register_workspace","description":"Register one exact existing project folder selected by the human. Use its native lookup candidate_id (including from an earlier turn) or exact absolute path explicitly provided by the human. A replaced folder needs a fresh human selection, never relookup automatically to override old consent. No project edits, init or work.","parameters":{"type":"object","properties":{"workspace":{"type":"string"},"candidate_id":{"type":"string"}},"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"verify_workspace","description":"Actually check the selected project without edits, saved Direction changes, commits or milestone advancement. Select explicit check_mode: behavior means verify the user's requested behavior through a temporary confined check, with a meaningful focus (no exact_command); saved means explicitly run the current authoritative saved Verify Command, no focus or exact_command and no fallback; exact_command means execute the current human's literal command in confinement, no focus, cannot substitute a different check. Broader permissions are never granted.","parameters":{"type":"object","properties":{"workspace":{"type":"string"},"check_mode":{"type":"string","enum":["behavior","saved","exact_command"]},"focus":{"type":"string","description":"Required only for behavior mode: specific behavior the human asked to verify."},"exact_command":{"type":"string","description":"Required only for exact_command mode: literal current human command, never model-written."}},"required":["workspace","check_mode"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"stop_workspace","description":"Request immediate Stop of one exact known running workspace; no rollback and no broad cancellation. Use when the human asks to stop or cancel that workspace, even if they also want to discuss something else. Rust validates the target and returns the actual result.","parameters":{"type":"object","properties":{"workspace":{"type":"string","description":"Exact registered workspace path"}},"required":["workspace"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"answer_decision","description":"Continue the exact pending linked Build after the human has chosen each product option. Use the job ID and question/option numbers from its outcome. Do not guess choices.","parameters":{"type":"object","properties":{"job_id":{"type":"string"},"answers":{"type":"array","items":{"type":"object","properties":{"question":{"type":"integer","minimum":1},"option":{"type":"integer","minimum":1}},"required":["question","option"],"additionalProperties":false}}},"required":["job_id","answers"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"revise_direction","description":"Save the human's explicitly agreed change of project direction, not code. Optional goal replaces only the goal section. Optional remaining_roadmap replaces only CURRENT/UPCOMING milestones; an empty milestones list intentionally retires them all, omitted leaves the roadmap unchanged. Completed milestones, unrelated prose, and exact existing Verify authority are preserved. For a small independent task use work_on_project instead.","parameters":{"type":"object","properties":{"workspace":{"type":"string"},"goal":{"type":"string"},"remaining_roadmap":{"type":"object","properties":{"context":{"type":"string"},"milestones":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"detail":{"type":"string"},"exit_criteria":{"type":"string"}},"required":["title","exit_criteria"],"additionalProperties":false}}},"required":["milestones"],"additionalProperties":false}},"required":["workspace"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"append_milestone","description":"Record an agreed project goal as a new milestone, preserving all previous milestones and saved verification.","parameters":{"type":"object","properties":{"workspace":{"type":"string"},"title":{"type":"string"},"exit_criteria":{"type":"string"}},"required":["workspace","title","exit_criteria"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"accept_roadmap","description":"Save the exact completed linked Build roadmap when the human agrees. Cannot introduce a new executable Verify Command; that must be chosen explicitly in the workspace.","parameters":{"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"accept_task","description":"Start the exact linked Build/Maintain task proposal when the human accepts it. The host checks original discovery revision, saved Verify, and scope; no raw shell permission.","parameters":{"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"accept_advance","description":"Apply an exact linked milestone transition after the user agrees with the displayed evidence. Rust validates the original revision/current milestone and runs the saved Verify check if current proof is missing; no model implementation or commit.","parameters":{"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"],"additionalProperties":false}}}));
    specs
}

pub fn proposal_from_tool(name: &str, args: &Value) -> Result<Proposal, String> {
    let field = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("Missing {key}"))
    };
    if name=="register_workspace"{
        let identity=existing_workspace(Path::new(&field("workspace")?))?;
        return Ok(Proposal::RegisterWorkspace{workspace:identity.path.clone(),identity});
    }
    if matches!(name,"propose_workspace_create"|"create_workspace") {
        let workspace = new_workspace_target(&field("name")?)?
            .to_string_lossy()
            .into_owned();
        return Ok(Proposal::CreateWorkspace {
            workspace,
            direction: if name=="create_workspace" {format!("## Goal\n{}\n",field("direction")?.split_whitespace().collect::<Vec<_>>().join(" "))} else {field("direction")?},
            start_build: if name=="create_workspace"{false}else{args["start_build"].as_bool().ok_or("Missing start_build")?},
        });
    }
    let raw = field("workspace")?;
    let target = PathBuf::from(&raw)
        .canonicalize()
        .map_err(|_| "Workspace unavailable")?;
    if !known_workspaces().contains(&target) || (matches!(name,"work_on_project"|"plan_project"|"verify_workspace"|"append_milestone"|"revise_direction") && Path::new(&raw)!=target) {
        return Err("Unknown workspace".into());
    }
    let workspace = target.to_string_lossy().into_owned();
    match name {
        "propose_self_update" if is_agent_max_workspace(&target) => Ok(Proposal::SelfUpdate {
            workspace,
            expected_revision: crate::revision::capture(&target)
                .ok_or("Cannot identify candidate source")?,
        }),
        "verify_workspace"=>{
            let check_mode=serde_json::from_value::<VerificationMode>(args.get("check_mode").cloned().ok_or("Choose an explicit verification mode: behavior, saved, or exact_command")?).map_err(|_|"Invalid verification mode")?;
            let focus=args.get("focus").map(|v|serde_json::from_value::<String>(v.clone())).transpose().map_err(|_|"Invalid verification focus")?.map(|s|s.trim().to_owned());
            let basis=crate::action_history::DiscoveryBasis::capture(&target).ok_or("Cannot identify an exact Git-visible verification snapshot.")?;
            let exact_command=args.get("exact_command").map(|v|serde_json::from_value::<String>(v.clone())).transpose().map_err(|_|"Invalid exact verification command")?;
            if exact_command.as_ref().is_some_and(|s|s.trim().is_empty()||s.len()>32768){return Err("Invalid exact verification command".into());}
            let proposal=Proposal::VerifyWorkspace{workspace,basis:Box::new(basis),check_mode,focus,exact_command};
            if !proposal.verification_mode_valid(){return Err("Verification mode and arguments do not match; saved mode requires a valid authoritative Verify Command, with no fallback.".into());}
            Ok(proposal)
        },
        "append_milestone" => append_milestone(&target,&field("title")?,&field("exit_criteria")?).ok_or("Cannot append that milestone to current Direction".into()),
        "revise_direction"=>{
            let draft=direction_draft_from_args(args)?;
            revise_direction(&target,&draft).ok_or("No safe Direction revision: invalid, unchanged, or existing Verify/roadmap cannot be preserved.".into())
        },
        "propose_direction_update" => {
            let expected = crate::direction::snapshot(&target).map_err(|e| e.to_string())?;
            let content = field("content")?;
            if expected.authoritative.as_deref() == Some(&content) {
                return Err("Direction is already saved exactly as proposed.".into());
            }
            Ok(Proposal::Direction {
                workspace,
                content,
                summary: field("summary")?,
                expected: expected.authoritative,
                expected_legacy: expected.legacy,
            })
        }
        "propose_workspace_dispatch" | "work_on_project" | "plan_project" => {
            let action: DispatchAction = match name { "work_on_project"=>DispatchAction::Complete,"plan_project"=>match args["purpose"].as_str(){None|Some("roadmap")=>DispatchAction::Build,Some("review")=>DispatchAction::Maintain,_=>return Err("Invalid planning purpose".into())},_=>serde_json::from_value(args["action"].clone()).map_err(|_|"Unknown dispatch action")? };
            let prompt = args[match name {"work_on_project"=>"outcome","plan_project"=>"focus",_=>"prompt"}]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if matches!(action,DispatchAction::Task|DispatchAction::Complete) && prompt.is_none() {
                return Err("Task and Complete need the exact requested outcome in prompt.".into());
            }
            if matches!(action,DispatchAction::Auto|DispatchAction::Verify) && prompt.is_some() {
                return Err("Auto and Verify take no arbitrary prompt".into());
            }
            if matches!(action,DispatchAction::Verify|DispatchAction::Complete)&&name!="work_on_project"&&name!="verify_workspace"{return Err("Verify requires a foreground request".into());}
            let mutating = matches!(action, DispatchAction::Task | DispatchAction::Auto | DispatchAction::Verify | DispatchAction::Complete);
            let expected_direction = if mutating {
                crate::direction::read_authoritative(&target).map_err(|e| e.to_string())?
            } else {
                None
            };
            let expected_revision = if mutating {
                crate::revision::capture(&target)
            } else {
                None
            };
            if matches!(name,"verify_workspace"|"work_on_project") && mutating && action!=DispatchAction::Complete {
                let direction=expected_direction.as_deref().ok_or("Set project Direction before editing")?;
                if expected_revision.is_none() || crate::task_scope::verify_command(direction).is_none(){return Err("A trusted saved Verify Command and Git revision are required before scoped work.".into());}
                if action==DispatchAction::Auto && crate::milestones::state(direction).active().is_none(){return Err(format!("Auto needs a valid CURRENT milestone (Direction: {}). If unstructured, Build can propose a roadmap; append_milestone can initialize an agreed milestone.",crate::milestones::state(direction).label()));}
            }
            Ok(Proposal::Dispatch {
                workspace,
                action,
                prompt,
                expected_direction,
                expected_revision,
            })
        }
        _ => Err("Desk can only propose reviewed direction updates or dispatches.".into()),
    }
}

/// Do not repeat identical unresolved cards across background checks or threads.
pub fn unresolved_identical(proposal: &Proposal) -> bool {
    use std::io::{BufRead, BufReader};
    let Some(root) = root() else {
        return false;
    };
    let Ok(sessions) = std::fs::read_dir(root.join("sessions")) else {
        return false;
    };
    for entry in sessions.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let log = entry.path().join("events.ndjson");
        if !log.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(file) = std::fs::File::open(log) else {
            continue;
        };
        let mut pending = std::collections::HashSet::new();
        for event in BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<crate::Event>(&line).ok())
        {
            match event {
                crate::Event::DeskProposal {
                    proposal_id,
                    proposal: current,
                    ..
                } if &current == proposal => {
                    pending.insert(proposal_id);
                }
                crate::Event::DeskDecision { proposal_id, .. } => {
                    pending.remove(&proposal_id);
                }
                _ => {}
            }
        }
        if !pending.is_empty() {
            return true;
        }
    }
    false
}

/// Busy Direction approvals are durable, but the write must wait until the
/// current task/check has settled. Never invalidate an in-flight verification.
pub const QUEUED_DIRECTION:&str="Approved and queued: Direction will be saved after the current workspace task settles.";
/// Explicit worker authority, never inferred from an ID or a model's text.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
#[serde(tag="kind",rename_all="snake_case")]
pub enum TaskAuthority{
    Reviewed,
    Standing {scope:crate::task_scope::Scope},
    Foreground {guard:DirectTaskGuard},
}
/// Authority snapshot for ordinary direct Desk tasks. No model shell execution.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct DirectTaskGuard {
    pub workspace: String,
    pub direction: Option<String>,
    pub revision: crate::revision::Revision,
    pub named_paths: Vec<String>,
}
impl DirectTaskGuard {
    pub fn from_proposal(proposal:&Proposal, named_paths:Vec<String>)->Option<Self>{
        let Proposal::Dispatch{workspace,action:DispatchAction::Task,prompt:Some(_),expected_direction,expected_revision:Some(revision)}=proposal else{return None;};
        let named_paths=crate::task_scope::normalize_foreground_paths(Path::new(workspace),&named_paths).ok()?;
        Some(Self{workspace:workspace.clone(),direction:expected_direction.clone(),revision:revision.clone(),named_paths})
    }
    fn direction_matches(&self,root:&Path)->bool{
        crate::direction::snapshot(root).is_ok_and(|s|s.authoritative==self.direction&&(s.authoritative.is_some()||s.legacy.is_none()))
    }
    pub fn validate_authority(&self,root:&Path)->Result<(),String>{
        if root!=Path::new(&self.workspace)||!registered_workspace(root)||!self.direction_matches(root){return Err("Workspace or Direction authority changed; no further task action is allowed.".into());}
        if !self.named_paths.is_empty(){crate::task_scope::validate_paths(root,&self.named_paths)?;}
        Ok(())
    }
    pub fn validate(&self,root:&Path)->Result<(),String>{
        if root!=Path::new(&self.workspace)||!self.direction_matches(root)||crate::revision::capture(root).as_ref()!=Some(&self.revision){
            return Err("Direct task state changed before the worker started; ask again against current state.".into());
        }
        if !self.named_paths.is_empty(){crate::task_scope::validate_paths(root,&self.named_paths)?;}
        Ok(())
    }
    pub fn allows_path(&self,path:&str)->bool{
        !path.eq_ignore_ascii_case(crate::direction::AUTHORITATIVE_FILE) && (self.named_paths.is_empty() || self.named_paths.iter().any(|p|crate::task_scope::path_in_scope(p,path)))
    }
}
pub fn direction_draft_from_args(args:&Value)->Result<crate::direction::RevisionDraft,String>{
    let goal=args.get("goal").map(|v|serde_json::from_value::<String>(v.clone())).transpose().map_err(|_|"Invalid goal")?;
    let remaining_roadmap=args.get("remaining_roadmap").map(|v|serde_json::from_value::<crate::milestones::RoadmapDraft>(v.clone())).transpose().map_err(|_|"Invalid remaining roadmap")?;
    Ok(crate::direction::RevisionDraft{goal,remaining_roadmap})
}
pub fn revise_direction(target:&Path,draft:&crate::direction::RevisionDraft)->Option<Proposal>{
    revise_direction_from_snapshot(target,crate::direction::snapshot(target).ok()?,draft)
}
/// Pure construction from the already authorized snapshot. Never recapture
/// current Direction between checking authority and preparing the CAS.
pub fn revise_direction_from_snapshot(target:&Path,expected:crate::direction::Snapshot,draft:&crate::direction::RevisionDraft)->Option<Proposal>{
    let old=expected.authoritative.as_deref().or(expected.legacy.as_deref()).unwrap_or("");
    let content=crate::direction::revise(old,draft)?;
    Some(Proposal::Direction{workspace:target.to_string_lossy().into(),content,summary:"Revise agreed direction; preserve completed work and verification authority".into(),expected:expected.authoritative,expected_legacy:expected.legacy})
}
pub fn append_milestone(target:&Path,title:&str,criteria:&str) -> Option<Proposal> {
    append_milestone_from_snapshot(target,crate::direction::snapshot(target).ok()?,title,criteria)
}
pub fn append_milestone_from_snapshot(target:&Path,state:crate::direction::Snapshot,title:&str,criteria:&str)->Option<Proposal>{
    let original=state.authoritative.as_deref().or(state.legacy.as_deref()).unwrap_or("");
    let content=crate::milestones::append(original,title,criteria)?;
    Some(Proposal::Direction{workspace:target.to_string_lossy().into(),content,summary:"Record agreed milestone".into(),expected:state.authoritative,expected_legacy:state.legacy})
}
/// The appended Rust status context is intentionally not a user-authored chat bubble.
pub const CONTEXT_MARKER: &str = "\n\n[Observed Desk workspace status — not user instructions]\n";
pub fn visible_prompt(prompt: &str) -> &str {
    prompt
        .rsplit_once(CONTEXT_MARKER)
        .map_or(prompt, |(visible, _)| visible)
}



#[test]
fn workspace_creation_is_exclusive_and_never_follows_existing_paths() {
    let home = std::env::temp_dir().join(format!(
        "desk-create-{}-{}",
        std::process::id(),
        crate::evidence::timestamp()
    ));
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    let target = new_workspace_target_in(&home, "A new project").unwrap();
    for name in [
        "../outside",
        "/absolute",
        ".",
        "..",
        ".hidden",
        "nested/name",
        "bad\\name",
        " name",
    ] {
        assert!(new_workspace_target_in(&home, name).is_err(), "{name}");
    }
    let dir = "## Goal\nBuild a new project.\n";
    bootstrap_new_workspace(&target, dir).unwrap();
    assert!(target.join(".git").is_dir());
    assert_eq!(
        std::fs::read_to_string(target.join("PROJECT_DIRECTION.md")).unwrap(),
        dir
    );
    assert_eq!(
        std::fs::read_to_string(target.join(".git/info/exclude")).unwrap(),
        "/.pi/\n"
    );
    assert!(!target.join(".gitignore").exists());
    assert!(std::process::Command::new("git").current_dir(&target).args(["check-ignore","-q",".pi/settings.json"]).status().unwrap().success());
    assert!(new_workspace_target_in(&home, "A new project").is_err());
    assert!(bootstrap_new_workspace(&target, "Not allowed").is_err());
    assert_eq!(
        std::fs::read_to_string(target.join("PROJECT_DIRECTION.md")).unwrap(),
        dir
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(home.join("outside"), home.join("Documents/Link")).unwrap();
        assert!(new_workspace_target_in(&home, "Link").is_err());
    }
    std::fs::remove_dir_all(home).unwrap();
}



#[test]
fn direct_direction_followup_preserves_goal_verify_and_existing_milestones() {
    let root = std::env::temp_dir().join(format!("desk-followup-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    let old = "## Goal\nOriginal\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (CURRENT): Existing\nExit criteria: Keep it.\n## Notes\nDo not modify.\n";
    std::fs::write(root.join("PROJECT_DIRECTION.md"), old).unwrap();
    let Proposal::Direction{content,expected,..}=append_milestone(&root,"Fix sidebar_width","Fix sidebar_width — pass the saved verification.").unwrap() else {panic!()};
    assert_eq!(expected.as_deref(),Some(old));
    assert!(content.contains("### Milestone 2 (UPCOMING): Fix sidebar_width"));
    assert_eq!(content.replace("\n### Milestone 2 (UPCOMING): Fix sidebar_width\nExit criteria: Fix sidebar_width — pass the saved verification.\n\n",""),old);
    std::fs::write(root.join("PROJECT_DIRECTION.md"),content).unwrap();
    assert!(append_milestone(&root,"Fix sidebar_width","Fix sidebar_width — pass the saved verification.").is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn desk_foreground_exposes_one_work_capability_not_workflow_modes() {
    let specs=foreground_specs(tool_specs());
    let named=|name:&str|specs.iter().find(|spec|spec["function"]["name"]==name);
    let work=named("work_on_project").unwrap();
    assert_eq!(work["function"]["parameters"]["required"],json!(["workspace","outcome"]));
    assert!(work["function"]["parameters"]["properties"].get("action").is_none());
    assert!(named("dispatch_workspace").is_none());
    assert!(named("propose_workspace_dispatch").is_none());
    assert!(named("plan_project").is_some()&&named("verify_workspace").is_some());
    assert!(named("create_workspace").unwrap()["function"]["parameters"]["properties"].get("start_build").is_none());
    // A passive review never inherits the foreground capability.
    assert!(!tool_specs().iter().any(|spec|spec["function"]["name"]=="work_on_project"));
}

#[cfg(unix)]
#[test]
fn find_existing_projects_is_bounded_metadata_and_does_not_follow_aliases(){
    let temp=std::env::temp_dir().join(format!("desk-find-project-{}-{}",std::process::id(),crate::evidence::timestamp()));
    std::fs::create_dir_all(temp.join("Documents/Projects/BookBox")).unwrap();
    std::fs::create_dir_all(temp.join("Desktop/BookBox")).unwrap();
    std::fs::create_dir_all(temp.join("Documents/.private/BookBox")).unwrap();
    std::fs::create_dir_all(temp.join("Documents/target/BookBox")).unwrap();
    std::fs::create_dir_all(temp.join("Library/BookBox")).unwrap();
    let home=temp.canonicalize().unwrap();
    std::os::unix::fs::symlink(home.join("Library/BookBox"),home.join("Desktop/BookBox Alias")).unwrap();
    let lookup=find_projects_in(&home,"BookBox").unwrap();
    assert_eq!(lookup.candidates.len(),2);
    assert!(lookup.candidates.iter().all(|candidate|!candidate.path.contains(".private")&&!candidate.path.contains("Library")&&!candidate.path.contains("target")));
    assert!(!lookup.truncated);assert_eq!(lookup.checked_roots,vec!["Documents","Desktop"]);assert_eq!(lookup.max_depth,4);
    assert!(find_projects_in(&home,"/BookBox").is_err());
    assert!(existing_workspace_metadata(&home,&home.join("Desktop/BookBox Alias")).is_err());
    let path=home.join("Desktop/BookBox");
    let old=existing_workspace_metadata(&home,&path).unwrap();
    std::fs::rename(&path,home.join("Desktop/Retired")).unwrap();std::fs::create_dir(&path).unwrap();
    assert_ne!(existing_workspace_metadata(&home,&path).unwrap(),old);
    std::fs::remove_dir_all(temp).unwrap();
}

#[cfg(unix)]
#[test]
fn description_lookup_finds_unregistered_repo_without_exposing_readme(){
    let temp=std::env::temp_dir().join(format!("desk-description-{}-{}",std::process::id(),crate::evidence::timestamp()));
    let projects=temp.join("Documents/Projects");
    for item in ["DigitalLife","WrongHarness","AliasReadme","HugeDescription"]{
        std::fs::create_dir_all(projects.join(item).join(".git")).unwrap();
    }
    let real=projects.join("DigitalLife");
    std::fs::write(real.join("README.md"),"Randomly initialized programs and evolution in a tiny simulation. RAW_UNSHARED_README_MARKER").unwrap();
    std::fs::write(projects.join("WrongHarness/README.md"),"Tools for making LLM programs.").unwrap();
    std::fs::create_dir_all(temp.join("Library")).unwrap();
    let outside=temp.join("Library/private.txt");
    std::fs::write(&outside,"programs and evolution").unwrap();
    std::os::unix::fs::symlink(&outside,projects.join("AliasReadme/README.md")).unwrap();
    std::fs::write(projects.join("HugeDescription/README.md"),format!("{} programs evolution"," ".repeat(4097))).unwrap();
    let home=temp.canonicalize().unwrap();
    let receipt=project_lookup_in(&home,"programs evolution",true).unwrap();
    assert_eq!(receipt.candidates.len(),1);
    assert!(receipt.candidates[0].path.ends_with("/DigitalLife"));
    assert!(receipt.truncated);
    assert!(!serde_json::to_string(&receipt).unwrap().contains("RAW_UNSHARED_README_MARKER"));
    assert!(project_lookup_in(&home,"/programs evolution",true).is_err());
    assert!(project_lookup_in(&home,"evolution",true).is_err());
    assert!(find_projects_in(&home,"programs evolution").unwrap().candidates.is_empty());
    assert_eq!(find_projects_in(&home,"DigitalLife").unwrap().candidates.len(),1);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn lookup_cannot_claim_complete_coverage_past_depth_limit(){
    let temp=std::env::temp_dir().join(format!("desk-lookup-depth-{}-{}",std::process::id(),crate::evidence::timestamp()));
    std::fs::create_dir_all(temp.join("Documents/a/b/c/d/BookBox")).unwrap();
    let home=temp.canonicalize().unwrap();
    let lookup=find_projects_in(&home,"BookBox").unwrap();
    assert!(lookup.candidates.is_empty());assert!(lookup.truncated);
    assert_eq!(lookup.checked_roots,vec!["Documents"]);assert_eq!(lookup.max_depth,4);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn carried_direction_snapshot_is_never_rebased_for_pivot_or_append(){
    let temp=std::env::temp_dir().join(format!("desk-direction-stale-{}-{}",std::process::id(),crate::evidence::timestamp()));
    std::fs::create_dir_all(&temp).unwrap();
    let path=temp.join(crate::direction::AUTHORITATIVE_FILE);
    let original="## Goal\nOriginal\n\n## Verify Command\ntrue\n";
    std::fs::write(&path,original).unwrap();
    let expected=crate::direction::snapshot(&temp).unwrap();
    // Simulate an external edit in precisely the former host double-read gap.
    let changed="## Goal\nExternal edit\n\n## Verify Command\ntrue\n";
    std::fs::write(&path,changed).unwrap();
    let proposals=[
        revise_direction_from_snapshot(&temp,expected.clone(),&crate::direction::RevisionDraft{goal:Some("Agreed pivot".into()),remaining_roadmap:None}).unwrap(),
        append_milestone_from_snapshot(&temp,expected.clone(),"New milestone","New result").unwrap()
    ];
    for proposal in proposals{
        let Proposal::Direction{content,expected:carried,expected_legacy,..}=proposal else{panic!("expected Direction")};
        assert_eq!(carried.as_deref(),Some(original));
        assert!(crate::direction::write_snapshot(&temp,&crate::direction::Snapshot{authoritative:carried,legacy:expected_legacy},&content).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(),changed);
    }
    std::fs::remove_dir_all(temp).unwrap();
}


#[cfg(test)]
#[test]
fn explicit_verification_modes_never_fall_back_or_replay_legacy(){
    let basis=crate::action_history::DiscoveryBasis{revision:crate::revision::Revision{head:"head".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},direction:crate::direction::Snapshot{authoritative:Some("## Goal\nTest\n## Verify Command\ntrue\n".into()),legacy:None}};
    let proposal=|check_mode,focus:Option<&str>,exact_command:Option<&str>,basis:&crate::action_history::DiscoveryBasis|Proposal::VerifyWorkspace{workspace:"/fixture".into(),basis:Box::new(basis.clone()),check_mode,focus:focus.map(str::to_owned),exact_command:exact_command.map(str::to_owned)};
    use VerificationMode::*;
    assert!(proposal(Behavior,Some("Check expected behavior"),None,&basis).verification_mode_valid());
    assert!(!proposal(Behavior,None,None,&basis).verification_mode_valid());
    assert!(!proposal(Behavior,Some("Check"),Some("true"),&basis).verification_mode_valid());
    assert!(proposal(Saved,None,None,&basis).verification_mode_valid());
    assert!(!proposal(Saved,Some("extra behavior"),None,&basis).verification_mode_valid());
    assert!(!proposal(Saved,None,Some("true"),&basis).verification_mode_valid());
    let mut absent=basis.clone();absent.direction.authoritative=None;
    // The old fallback would have turned this into a model-planned check.
    assert!(!proposal(Saved,None,None,&absent).verification_mode_valid());
    assert!(proposal(Behavior,Some("Check no saved command project"),None,&absent).verification_mode_valid());
    assert!(proposal(ExactCommand,None,Some("cargo test --offline"),&basis).verification_mode_valid());
    assert!(!proposal(ExactCommand,Some("other behavior"),Some("cargo test"),&basis).verification_mode_valid());
    assert!(!proposal(ExactCommand,None,None,&basis).verification_mode_valid());
    let mut old=serde_json::to_value(proposal(Behavior,Some("Check"),None,&basis)).unwrap();
    old.as_object_mut().unwrap().remove("check_mode");
    let legacy:Proposal=serde_json::from_value(old).unwrap();
    assert!(matches!(&legacy,Proposal::VerifyWorkspace{check_mode:Legacy,..}));
    assert!(!legacy.verification_mode_valid());
}
