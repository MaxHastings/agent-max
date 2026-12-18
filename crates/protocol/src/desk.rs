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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchAction {
    Build,
    Maintain,
    Task,
    Auto,
}

impl DispatchAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Maintain => "Maintain",
            Self::Task => "Task",
            Self::Auto => "Auto",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Proposal {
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
            | Self::Direction { workspace, .. }
            | Self::Dispatch { workspace, .. }
            | Self::SelfUpdate { workspace, .. } => workspace,
        }
    }

    /// Revalidate the exact canonical target when the human approves.
    pub fn target(&self) -> Result<PathBuf, String> {
        let path = PathBuf::from(self.workspace());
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
    pub fn validate_dispatch(&self, path: &Path) -> Result<(), String> {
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
            if matches!(action, DispatchAction::Task | DispatchAction::Auto)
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
    let ignore = target.join(".gitignore");
    use std::io::Write;
    std::fs::OpenOptions::new().write(true).create_new(true).open(ignore).and_then(|mut f|f.write_all(b"/.pi/\n"))
        .map_err(|e|format!("Workspace and Direction created at {}; could not save the initial ignore file: {e}. Open it manually to recover.",target.display()))?;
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
        json!({"type":"function","function":{"name":"source_workspace","description":"Read actual source, search, list changed paths or inspect a diff for a known workspace without approval or editing. Use for recent code or concrete diagnosis. Source is limited to the workspace's configured Builder provider; use investigate_workspace if Desk uses another provider.","parameters":{"type":"object","properties":{"workspace":workspace,"operation":{"type":"string","enum":["list","search","read","changes","diff"]},"path":{"type":"string"},"pattern":{"type":"string","description":"Substring or exact identifier when symbol is true."},"symbol":{"type":"boolean","description":"Match case-sensitive whole identifier boundaries; lexical hits include comments and strings."},"start_line":{"type":"integer"},"end_line":{"type":"integer"},"scope":{"type":"string","enum":["worktree","recent"]}},"required":["workspace","operation"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"investigate_workspace","description":"Ask one fresh, independent read-only source investigator using the known workspace's Builder provider. Returns grounded findings and citations in this conversation, no task/approval, writes or commands. Use for broad investigations or cross-provider source privacy.","parameters":{"type":"object","properties":{"workspace":workspace,"question":{"type":"string"}},"required":["workspace","question"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"react","description":"Acknowledge the current user's message with one emoji instead of a text reply, only when that is the complete conversational response (e.g. thanks or a joke). Never use to approve, confirm work, answer a question, or substitute for a needed reply. Use as the only tool call.","parameters":{"type":"object","properties":{"emoji":{"type":"string","enum":["👍","❤️","😂","🎉","🙌","🙂"]}},"required":["emoji"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_create","description":"After the user wants a new project, propose a NEW folder directly under their Documents, initialize an empty Git repository, save initial PROJECT_DIRECTION.md, register it and optionally start read-only Build. If the user actually requested creation, quote their current message in user_request and optionally the earlier exact creation request in prior_request; only a fresh folder and neutral goal are created. Otherwise propose for approval. Do not use for existing folders.","parameters":{"type":"object","properties":{"name":{"type":"string","description":"Single new folder name, not a path"},"direction":{"type":"string","description":"Exact initial PROJECT_DIRECTION.md, concise goal; include a Verify Command only when known, not invented"},"start_build":{"type":"boolean","description":"Whether to immediately begin read-only Build discovery after approval"},"user_request":{"type":"string","description":"Exact current user message authorizing creation, not a status or brainstorm suggestion."},"prior_request":{"type":"string","description":"Optional verbatim recent user request to create a project, if the current message supplies its idea."}},"required":["name","direction","start_build"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_self_update","description":"Propose preparing a verified candidate of Agent Max from the known Agent Max source workspace. Does not build, replace or restart anything. The operator must approve the candidate build and explicitly install the verified result.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"workspace_history","description":"Read recent distinct historical observations, decisions and actual runs. Page with next_offset; evidence_id retrieves an original observation, proposal_id retrieves original action transitions.","parameters":{"type":"object","properties":{"workspace":workspace,"evidence_id":{"type":"integer"},"proposal_id":{"type":"string"},"offset":{"type":"integer","description":"Page offset (default 0)."}},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"inspect_workspace","description":"Read only the current Git facts, direction and actual historical verification evidence of a known workspace. No source files, secrets, edits or commands.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_direction_update","description":"Propose replacement PROJECT_DIRECTION.md for a known workspace. Does not write it. Human approval comes first.","parameters":{"type":"object","properties":{"workspace":workspace,"content":{"type":"string","description":"Exact complete replacement document"},"summary":{"type":"string","description":"Why the direction should change"}},"required":["workspace","content","summary"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_dispatch","description":"Route requested read-only Build/Maintain or an already scoped Auto, otherwise propose for approval. Auto requires no prompt and an agreed CURRENT milestone. Quote the exact current user request only if it authorizes this action; status is not authorization.","parameters":{"type":"object","properties":{"workspace":workspace,"action":{"type":"string","enum":["build","maintain","task","auto"]},"prompt":{"type":"string","description":"Optional focus; required for task, omit for Auto"},"user_request":{"type":"string","description":"Exact current user request for this action; omit for suggestions."}},"required":["workspace","action"],"additionalProperties":false}}}),
    ]
}

fn direct_action_clause(s:&str)->String{
    let normalized=s.trim().trim_end_matches(['?','.','!']).to_ascii_lowercase().replace('’',"'");
    let mut rest=normalized.as_str();
    for suffix in [" please"," now"] {if let Some(s)=rest.strip_suffix(suffix){rest=s;}}
    for prefix in ["please ","can you ","could you ","can we ","could we ","would you ","i'd like you to ","i want to ","i need to ","let's "] {
        if let Some(s)=rest.strip_prefix(prefix){rest=s;break;}
    }
    rest.strip_prefix("just ").unwrap_or(rest).to_owned()
}

fn creation_clause(s:&str,name:Option<&str>)->bool{
    let normalized=direct_action_clause(s);
    let Some(mut rest)=["create ","make ","start ","set up ","add "].iter().find_map(|p|normalized.strip_prefix(p))else{return false;};
    for prefix in ["a ","an ","new "] {if let Some(t)=rest.strip_prefix(prefix){rest=t;}}
    let Some(t)=["workspace","project","folder"].iter().find_map(|word|rest.strip_prefix(word).filter(|r|r.is_empty()||r.starts_with(' '))) else{return false;};
    let mut tail=t.trim();
    if let Some(t)=tail.strip_suffix(" and start build").or_else(||tail.strip_suffix(" and build it")){tail=t;}
    for prefix in ["named ","called ","for "] {if let Some(t)=tail.strip_prefix(prefix){tail=t;break;}}
    match name {Some(name)=>!name.is_empty()&&tail==name,None=>tail.is_empty()}
}

/// Actual prior user messages only, newest first. Cancelled or consumed
/// creation requests are not submitted again.
pub fn pending_creation_request(recent:&[String])->Option<&str>{
    // Continue only through an adjacent conversation about choosing an idea.
    // Any other human turn expires the generic creation request; do not guess
    // whether an old request is still active after unrelated discussion.
    for s in recent {
        if creation_clause(s,None){return Some(s);}
        let normalized=direct_action_clause(s).replace("brain storm","brainstorm");
        let mut rest=normalized.as_str();
        for prefix in ["idk ","i don't know ","lets ","let's "]{
            if let Some(t)=rest.strip_prefix(prefix){rest=t;}
        }
        if !matches!(rest,"brainstorm"|"brainstorm ideas"){break;}
    }
    None
}

/// Exact work observed by the native host when the human sent a Desk turn.
/// A delayed semantic Stop may not cancel a replacement job.
#[derive(Clone,Debug,serde::Serialize,serde::Deserialize,PartialEq,Eq)]
pub struct ActiveWork{
    pub workspace:String,
    pub session:Option<String>,
    pub turn:Option<u64>,
    pub auto_id:Option<String>,
}
pub fn host_deadline_ms()->u64{
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64
}
pub const HOST_ACTION_WAIT_MS:u64=10_000;

/// Interactive contracts describe an actual narrowly scoped request; scheduled
/// reviews keep the proposal contracts. Both share the same validated effect.
pub fn foreground_specs(mut specs:Vec<Value>)->Vec<Value>{
    for spec in &mut specs{
        let function=&mut spec["function"];
        match function["name"].as_str(){
            Some("propose_workspace_create")=>{
                function["name"]=json!("create_workspace");
                if let Some(props)=function["parameters"]["properties"].as_object_mut(){props.remove("user_request");props.remove("prior_request");}
                function["description"]=json!("Create a NEW empty folder and register a workspace with the user's neutral goal. This mechanical action does not choose a stack, form factor, or start implementation. Use when a genuine user request to create a workspace has a selected project idea; do not wait for implementation choices. Rust binds the actual current human message and pending creation request; no need to copy conversational authorization. Rust validates before effect.");
            },
            Some("propose_workspace_dispatch")=>{
                function["name"]=json!("dispatch_workspace");
                if let Some(props)=function["parameters"]["properties"].as_object_mut(){props.remove("user_request");}
                function["description"]=json!("Route an actually requested workspace Build, Maintain, or existing milestone Auto; Build/Maintain are read-only discovery. Rust binds actual current human message. Auto must have an agreed current milestone and no prompt. Do not call for status or brainstorming. Rust validates target, authority and scope.");
            },
            _=>{}
        }
    }
    specs.push(json!({"type":"function","function":{"name":"stop_workspace","description":"Request immediate Stop of one exact known running workspace; no rollback and no broad cancellation. Use when the human asks to stop or cancel that workspace, even if they also want to discuss something else. Rust validates the target and returns the actual result.","parameters":{"type":"object","properties":{"workspace":{"type":"string","description":"Exact registered workspace path"}},"required":["workspace"],"additionalProperties":false}}}));
    specs
}

/// The model interprets conversation, but cannot invent a user turn or grant
/// arbitrary permission. These narrowly scoped effects have no standing grant.
/// Lexical action evidence is deliberately conservative; ambiguous language
/// falls back to the existing explicit approval path.
pub fn interactive_request(proposal:&Proposal, current:&str, recent_user:&[String], args:&Value) -> bool {
    if args["user_request"].as_str()!=Some(current) || current.trim().is_empty() {return false;}
    let tokens=|s:&str|s.replace(['\'','’'],"").split(|c:char|!c.is_alphanumeric()).filter(|s|!s.is_empty()).map(str::to_ascii_lowercase).collect::<Vec<_>>();
    let contrary=|s:&str|tokens(s).iter().any(|x|matches!(x.as_str(),"not"|"never"|"dont"|"avoid"|"disable"|"prevent"|"without"|"if"|"later"|"hypothetically"|"status"|"whether"|"already"|"cancel"|"stop"|"explain"|"tell"|"what"|"why"));
    // These are intentionally direct-action clauses, not a general natural
    // language classifier. The model interprets intent; uncertain action
    // phrasing stays conversational rather than mutating a workspace.
    match proposal {
        Proposal::CreateWorkspace{workspace,start_build,..}=>{
            if contrary(current) {return false;}
            // A named fresh folder can be created directly; an elliptical idea
            // resolves a preceding actual creation request, not an invented one.
            let name=Path::new(workspace).file_name().and_then(|n|n.to_str()).unwrap_or_default().to_ascii_lowercase();
            let explicit=creation_clause(current,Some(&name));
            let prior=args["prior_request"].as_str().is_some_and(|prior| {
                pending_creation_request(recent_user)==Some(prior)
                && !current.contains('?') && tokens(current).len()>=2
                && !tokens(current).iter().any(|w|matches!(w.as_str(),"or"|"maybe"|"can"|"could"|"would"|"will"|"should"|"wait"|"until"|"later"|"tomorrow"))
                // A bare selected project idea is a narrow noun-phrase form,
                // or an explicit positive "make/build/create ..." clause.
                // General unrelated chat is not automatic creation authority.
                && (tokens(current).first().is_some_and(|w|matches!(w.as_str(),"a"|"an"|"the"))
                    || ["make ","build ","create "].iter().any(|prefix|direct_action_clause(current).starts_with(prefix)))
            });
            (explicit||prior) && (!start_build || direct_action_clause(current).ends_with(" and start build") || direct_action_clause(current).ends_with(" and build it"))
        },
        Proposal::Dispatch{workspace,action:DispatchAction::Auto,prompt:None,expected_direction:Some(direction),..}=>{
            // Mutating Auto is deliberately a small positive command grammar,
            // not a blacklist or a claim to understand arbitrary natural language.
            let normalized=direct_action_clause(current);
            let clause=normalized.as_str();
            let target=Path::new(workspace).file_name().and_then(|n|n.to_str()).unwrap_or_default().to_ascii_lowercase();
            let mut tail=None;
            for prefix in ["start auto","run auto","enable auto","turn on auto","auto","have it auto"] {
                if let Some(rest)=clause.strip_prefix(prefix).filter(|r|r.is_empty()||r.starts_with(' ')){
                    tail=Some(rest.trim());break;
                }
            }
            let explicit_put=!target.is_empty()&&clause==format!("put {target} on auto");
            let exact=explicit_put||tail.is_some_and(|t|{
                let t=t.strip_prefix("for ").or_else(||t.strip_prefix("on ")).unwrap_or(t);
                t.is_empty()||!target.is_empty()&&t==target
            });
            exact && crate::milestones::parse(direction).active().is_some()
        },
        _=>false,
    }
}

pub fn proposal_from_tool(name: &str, args: &Value) -> Result<Proposal, String> {
    let field = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("Missing {key}"))
    };
    if matches!(name,"propose_workspace_create"|"create_workspace") {
        let workspace = new_workspace_target(&field("name")?)?
            .to_string_lossy()
            .into_owned();
        return Ok(Proposal::CreateWorkspace {
            workspace,
            direction: field("direction")?,
            start_build: args["start_build"].as_bool().ok_or("Missing start_build")?,
        });
    }
    let raw = field("workspace")?;
    let target = PathBuf::from(&raw)
        .canonicalize()
        .map_err(|_| "Workspace unavailable")?;
    if !known_workspaces().contains(&target) {
        return Err("Unknown workspace".into());
    }
    let workspace = target.to_string_lossy().into_owned();
    match name {
        "propose_self_update" if is_agent_max_workspace(&target) => Ok(Proposal::SelfUpdate {
            workspace,
            expected_revision: crate::revision::capture(&target)
                .ok_or("Cannot identify candidate source")?,
        }),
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
        "propose_workspace_dispatch" | "dispatch_workspace" => {
            let action: DispatchAction = serde_json::from_value(args["action"].clone())
                .map_err(|_| "Unknown dispatch action")?;
            let prompt = args["prompt"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if action == DispatchAction::Task && prompt.is_none() {
                return Err("A task needs its exact prompt".into());
            }
            if action == DispatchAction::Auto && prompt.is_some() {
                return Err("Auto follows the current milestone, not an arbitrary prompt".into());
            }
            let mutating = matches!(action, DispatchAction::Task | DispatchAction::Auto);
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
/// Authority snapshot for ordinary direct Desk tasks. No model shell execution.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct DirectTaskGuard {
    pub workspace: String,
    pub direction: Option<String>,
    pub revision: crate::revision::Revision,
    pub named_paths: Vec<String>,
}
impl DirectTaskGuard {
    pub fn from_proposal(proposal:&Proposal)->Option<Self>{
        let Proposal::Dispatch{workspace,action:DispatchAction::Task,prompt:Some(prompt),expected_direction,expected_revision:Some(revision)}=proposal else{return None;};
        let root=Path::new(workspace);
        let mut named_paths=Vec::new();
        for word in prompt.split_whitespace(){
            let raw=word.trim_matches(['`','"', '\'', ',', '.', ';', ':', ')', '(']);
            let path=Path::new(raw);
            if raw.contains('/') && path.components().all(|c|matches!(c,std::path::Component::Normal(_))) && root.join(path).is_file() && !named_paths.contains(&raw.to_owned()){
                named_paths.push(raw.to_owned());
            }
        }
        Some(Self{workspace:workspace.clone(),direction:expected_direction.clone(),revision:revision.clone(),named_paths})
    }
    pub fn validate(&self,root:&Path)->Result<(),String>{
        if root!=Path::new(&self.workspace)||crate::direction::read_authoritative(root).ok()!=Some(self.direction.clone())||crate::revision::capture(root).as_ref()!=Some(&self.revision){
            return Err("Direct task state changed before the worker started; ask again against current state.".into());
        }
        Ok(())
    }
    pub fn allows_path(&self,path:&str)->bool{
        path!=crate::direction::AUTHORITATIVE_FILE && (self.named_paths.is_empty() || self.named_paths.iter().any(|p|p==path))
    }
}
/// Strict, human-authored task command with a unique registered target and exact
/// prompt. Model-generated proposals never turn into implicit authorization.
pub fn direct_task(prompt: &str, known: &[PathBuf]) -> Option<Proposal> {
    let prompt = prompt.trim();
    let lower = prompt.to_ascii_lowercase();
    let polite = ["can you ", "could you ", "please "].iter()
        .find(|p| lower.starts_with(**p)).map_or(0, |p| p.len());
    let prompt = &prompt[polite..];
    let lower = prompt.to_ascii_lowercase();
    let prefix = ["run task for ", "start task for ", "execute task for ", "set up a task for "]
        .iter().find(|p| lower.starts_with(**p))?;
    let rest = &prompt[prefix.len()..];
    let lower = rest.to_ascii_lowercase();
    let idx = [":", " so we can ", " to ", " so i can "].iter()
        .filter_map(|sep| lower.find(sep).map(|idx| (idx, sep.len())))
        .min_by_key(|(idx, _)| *idx)?;
    let (name, description) = (&rest[..idx.0], &rest[idx.0 + idx.1..]);
    let description = description.trim();
    if description.is_empty() { return None; }
    let name = name.trim().trim_start_matches("the ").trim_end_matches(" repo");
    let matches: Vec<_> = known.iter().filter(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name))
        || (name.eq_ignore_ascii_case("Agent Max") && is_agent_max_workspace(p))
    }).collect();
    if matches.len() != 1 { return None; }
    let target = matches[0];
    Some(Proposal::Dispatch { workspace:target.display().to_string(), action:DispatchAction::Task,
        prompt:Some(description.into()), expected_direction:crate::direction::read_authoritative(target).ok()?,
        expected_revision:Some(crate::revision::capture(target)?) })
}

/// A named Stop/Cancel is a human control, not a model interpretation. It never
/// authorizes edits or another workspace and refuses ambiguous registered names.
pub fn direct_stop(prompt: &str, known: &[PathBuf]) -> Option<PathBuf> {
    let prompt = prompt.trim();
    let lower = prompt.to_ascii_lowercase();
    let polite = ["can you ", "could you ", "please "].iter()
        .find(|p| lower.starts_with(**p)).map_or(0, |p| p.len());
    let prompt = &prompt[polite..];
    let lower = prompt.to_ascii_lowercase();
    let prefix = ["stop task for ", "cancel task for ", "stop work on ", "cancel work on ", "stop ", "cancel "]
        .iter().find(|p| lower.starts_with(**p))?;
    let name=prompt[prefix.len()..].trim().trim_end_matches(['.','!','?']).trim();
    let matches:Vec<_>=known.iter().filter(|p| p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.eq_ignore_ascii_case(name))
        || (name.eq_ignore_ascii_case("Agent Max") && is_agent_max_workspace(p))).collect();
    (matches.len()==1).then(||matches[0].clone())
}

/// Explicit follow-up means add the just-dispatched task to its existing roadmap,
/// not general authority to rewrite the project's goal or verification command.
pub fn is_direction_followup(prompt: &str) -> bool {
    let prompt = prompt.trim().trim_end_matches(['?', '.', '!']).to_ascii_lowercase();
    let prompt = ["can you ", "could you ", "please "].iter()
        .find_map(|p| prompt.strip_prefix(p)).unwrap_or(&prompt);
    matches!(prompt, "update the direction too" | "update direction too" |
        "update the direction" | "update direction" | "add that to the direction" |
        "add this to the direction" | "add it to the direction" |
        "keep the roadmap in sync too" | "keep the direction in sync too" |
        "add that to the roadmap" | "update the roadmap too")
}
pub fn direction_for_task(task: &Proposal) -> Option<Proposal> {
    let Proposal::Dispatch { workspace, action: DispatchAction::Task, prompt: Some(task), .. } = task else {return None;};
    let target = Path::new(workspace);
    let state = crate::direction::snapshot(target).ok()?;
    let original = state.authoritative.as_ref()?;
    let task = task.split_whitespace().collect::<Vec<_>>().join(" ");
    if task.is_empty() {return None;}
    let plan = crate::milestones::parse(original);
    if plan.milestones.iter().any(|m| m.title == task || m.exit_criteria.as_deref() == Some(format!("{task} — pass the saved verification.").as_str())) {return None;}
    let number = plan.milestones.iter().map(|m|m.number).max().unwrap_or(0).checked_add(1)?;
    let status = if plan.active().is_some() { "UPCOMING" } else { "CURRENT" };
    // Insert only within the existing Milestones section, preserving every other byte.
    let mut start = None;
    let mut end = original.len();
    let mut offset = 0;
    for part in original.split_inclusive('\n') {
        if part.trim_end() == "## Milestones" {
            if start.is_some() { return None; }
            start = Some(offset + part.len());
        } else if start.is_some() && part.starts_with("## ") && end == original.len() {
            end = offset;
        }
        offset += part.len();
    }
    let start = start?;
    if end < start { return None; }
    let mut content = original[..end].to_owned();
    if !content.ends_with('\n') {content.push('\n');}
    let title = task.split_once(',').map_or(task.as_str(), |(title,_)|title.trim());
    content.push_str(&format!("\n### Milestone {number} ({status}): {title}\nExit criteria: {task} — pass the saved verification.\n\n"));
    content.push_str(&original[end..]);
    Some(Proposal::Direction { workspace:workspace.clone(), content, summary:"Record the dispatched task in Direction".into(), expected:state.authoritative, expected_legacy:state.legacy })
}
/// Deterministic direct read-only commands, never a model-inferred permission.
pub fn direct_read_only(prompt: &str, known: &[PathBuf]) -> Option<Proposal> {
    let mut prompt = prompt.trim();
    for polite in ["please ", "can you ", "could you "] {
        if prompt
            .get(..polite.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(polite))
        {
            prompt = prompt[polite.len()..].trim_start();
        }
    }
    let (action, rest) = [
        ("maintain ", DispatchAction::Maintain),
        ("find next step for ", DispatchAction::Build),
    ]
    .iter()
    .find_map(|(verb, action)| {
        prompt
            .get(..verb.len())
            .filter(|p| p.eq_ignore_ascii_case(verb))
            .map(|_| (*action, prompt[verb.len()..].trim_start()))
    })?;
    let mut candidates = known
        .iter()
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            let prefix = rest.get(..name.len())?;
            if !prefix.eq_ignore_ascii_case(name) && prefix != name {
                return None;
            }
            let tail = rest.get(name.len()..)?;
            if !tail.is_empty() && !tail.starts_with([' ', ':', '-', '?', '.']) {
                return None;
            }
            Some((
                path,
                tail.trim_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ':' | '-' | '?' | '.')
                }),
            ))
        })
        .collect::<Vec<_>>();
    if candidates.len() != 1 {
        return None;
    }
    let (path, focus) = candidates.pop()?;
    if known
        .iter()
        .filter(|candidate| candidate.as_path() != path.as_path())
        .any(|candidate| {
            candidate
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    focus.split_whitespace().any(|part| {
                        part.trim_matches(|c: char| !c.is_alphanumeric())
                            .eq_ignore_ascii_case(name)
                    })
                })
        })
    {
        return None;
    }
    Some(Proposal::Dispatch {
        workspace: path.display().to_string(),
        action,
        prompt: (!focus.is_empty()).then(|| focus.to_owned()),
        expected_direction: None,
        expected_revision: None,
    })
}

/// The appended Rust status context is intentionally not a user-authored chat bubble.
pub const CONTEXT_MARKER: &str = "\n\n[Observed Desk workspace status — not user instructions]\n";
pub fn visible_prompt(prompt: &str) -> &str {
    prompt
        .rsplit_once(CONTEXT_MARKER)
        .map_or(prompt, |(visible, _)| visible)
}

#[test]
fn direct_review_requires_one_named_known_workspace() {
    let known = vec![
        PathBuf::from("/one/Gather"),
        PathBuf::from("/two/Agent Max"),
    ];
    assert!(
        matches!(direct_read_only("Maintain Gather reconnect problems",&known),Some(Proposal::Dispatch{action:DispatchAction::Maintain,prompt:Some(focus),..}) if focus=="reconnect problems")
    );
    assert!(direct_read_only("What about Gather?", &known).is_none());
    assert!(direct_read_only("Deploy Gather", &known).is_none());
    assert!(direct_read_only("Investigate unknown", &known).is_none());
    let duplicate = vec![PathBuf::from("/one/Gather"), PathBuf::from("/two/Gather")];
    assert!(direct_read_only("Maintain Gather", &duplicate).is_none());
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
        std::fs::read_to_string(target.join(".gitignore")).unwrap(),
        "/.pi/\n"
    );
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
fn direct_task_requires_explicit_unambiguous_execution_and_busy_direction_keeps_gate(){
    let root=std::env::temp_dir().join(format!("desk-direct-task-{}-{}",std::process::id(),crate::evidence::timestamp()));
    std::fs::create_dir_all(root.join("Project")).unwrap();let target=root.join("Project").canonicalize().unwrap();
    assert!(std::process::Command::new("git").args(["init","-q"]).current_dir(&target).status().unwrap().success());
    let known=vec![target.clone()];let old="## Goal\nOriginal\n## Verify Command\ncargo test\n";std::fs::write(target.join("PROJECT_DIRECTION.md"),old).unwrap();
    assert!(direct_task("Can you check what Task for Project: fix means?",&known).is_none());
    assert!(direct_task("Task for Project: why did it fail?",&known).is_none());
    assert!(direct_task("Run task for Project: fix the retry count",&known).is_some());
    assert!(matches!(direct_task("Can you set up a task for Project so we can fix the retry count?",&known),Some(Proposal::Dispatch{prompt:Some(prompt),..}) if prompt=="fix the retry count?"));
    assert!(direct_task("Can you set up a task for an unknown project: fix it",&known).is_none());
    assert!(direct_task("Could we think about setting up a task for Project: fix it",&known).is_none());
    assert!(direct_task("Run task for Project: fix it",&[target.clone(),target.join("nested/Project")]).is_none());
    assert!(direct_read_only("Review Project's source",&known).is_none());
    let proposal=|content:&str|Proposal::Direction{workspace:target.display().to_string(),content:content.into(),summary:"Edit goal".into(),expected:Some(old.into()),expected_legacy:None};
    assert!(matches!(proposal("## Goal\nNew milestone\n## Verify Command\ncargo test\n"),Proposal::Direction{..}));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn direct_direction_followup_preserves_goal_verify_and_existing_milestones() {
    let root = std::env::temp_dir().join(format!("desk-followup-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    let old = "## Goal\nOriginal\n## Verify Command\n./verify.sh\n## Milestones\n### Milestone 1 (CURRENT): Existing\nExit criteria: Keep it.\n## Notes\nDo not modify.\n";
    std::fs::write(root.join("PROJECT_DIRECTION.md"), old).unwrap();
    let task = Proposal::Dispatch { workspace:root.to_string_lossy().into(), action:DispatchAction::Task,prompt:Some("Fix sidebar_width".into()),expected_direction:None,expected_revision:None };
    assert!(is_direction_followup("Can you update the direction too?"));
    assert!(is_direction_followup("Keep the roadmap in sync too."));
    assert!(!is_direction_followup("What if we update the direction?"));
    let Proposal::Direction{content,expected,..}=direction_for_task(&task).unwrap() else {panic!()};
    assert_eq!(expected.as_deref(),Some(old));
    assert!(content.contains("### Milestone 2 (UPCOMING): Fix sidebar_width"));
    assert_eq!(content.replace("\n### Milestone 2 (UPCOMING): Fix sidebar_width\nExit criteria: Fix sidebar_width — pass the saved verification.\n\n",""),old);
    std::fs::write(root.join("PROJECT_DIRECTION.md"),content).unwrap();
    assert!(direction_for_task(&task).is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn direct_stop_requires_one_explicit_named_target() {
    let known=vec![PathBuf::from("/one/AlphaKit"),PathBuf::from("/two/BetaKit")];
    assert_eq!(direct_stop("Stop task for BetaKit",&known),Some(known[1].clone()));
    assert_eq!(direct_stop("Could you cancel work on AlphaKit?",&known),Some(known[0].clone()));
    assert!(direct_stop("What would happen if we stop BetaKit?",&known).is_none());
    assert!(direct_stop("Stop AlphaKit and BetaKit",&known).is_none());
    assert!(direct_stop("Stop unknown",&known).is_none());
    assert!(direct_stop("Stop BetaKit",&[known[1].clone(),PathBuf::from("/other/BetaKit")]).is_none());
}

#[test]
fn foreground_scoped_actions_require_current_affirmative_request_and_creation_provenance(){
    let create=Proposal::CreateWorkspace{workspace:"/fixture/LocalJournal".into(),direction:"neutral".into(),start_build:false};
    let prior="I want to create a new workspace";
    let idea="a local journaling app";
    let args=json!({"user_request":idea,"prior_request":prior});
    assert!(interactive_request(&create,idea,&["idk lets brain storm".into(),prior.into()],&args));
    assert!(!interactive_request(&create,idea,&[],&args));
    assert!(!interactive_request(&create,"idk lets brain storm",&[prior.into()],&json!({"user_request":"idk lets brain storm","prior_request":prior})));
    for unrelated in ["thank you very much","Good morning","I need coffee","hello there","My PC is loud","No thanks","sounds good","an offline calendar or a journaling app","a local journaling app, or maybe a budget app","a local app can wait until tomorrow"]{
        assert!(!interactive_request(&create,unrelated,&[prior.into()],&json!({"user_request":unrelated,"prior_request":prior})));
    }
    for pivot in ["nevermind","I changed my mind","instead let's discuss my PC","cancel.","Good morning"]{
        assert_eq!(pending_creation_request(&[pivot.into(),prior.into()]),None);
        assert!(!interactive_request(&create,idea,&[pivot.into(),prior.into()],&args));
    }
    for request in ["Create a new workspace named LocalJournal","Can you make a workspace called LocalJournal please"] {
        assert!(interactive_request(&create,request,&[],&json!({"user_request":request})),"{request}");
    }
    for request in ["Can you show me how to create a workspace named LocalJournal?","Can you teach me to create a project LocalJournal?","Please create a workspace called LocalJournal after lunch","Would we create a workspace LocalJournal?"] {
        assert!(!interactive_request(&create,request,&[],&json!({"user_request":request})),"{request}");
    }
    assert!(!interactive_request(&create,idea,&["never mind".into(),prior.into()],&args));
    assert!(!interactive_request(&create,"status on journal?",&[prior.into()],&json!({"user_request":"status on journal?","prior_request":prior})));
    let direction="## Goal\nJournal\n## Milestones\n### Milestone 1 (CURRENT): Journal\nExit criteria: works.\n";
    let auto=Proposal::Dispatch{workspace:"/fixture/LocalJournal".into(),action:DispatchAction::Auto,prompt:None,expected_direction:Some(direction.into()),expected_revision:None};
    for request in ["Could we just have it auto?","Please start Auto LocalJournal","Auto LocalJournal","Can you run Auto for LocalJournal please","Let's put LocalJournal on auto","I'd like you to start Auto for LocalJournal","Auto LocalJournal now"]{
        assert!(interactive_request(&auto,request,&[],&json!({"user_request":request})),"{request}");
    }
    for request in ["Please don't Auto LocalJournal","Could we avoid Auto LocalJournal?","Can you explain Auto?","Could we start Auto if it works?","Could we start Auto later?","status on auto","What if we start Auto?","I want to disable Auto LocalJournal","Can you show me how to start Auto LocalJournal?","Can you teach me to start Auto LocalJournal?","Would we start Auto LocalJournal?","Would we start Auto LocalJournal tomorrow?","Please start Auto LocalJournal only after I say yes","Could you write a guide on how to start Auto LocalJournal?","Start Auto AnotherProject"]{
        assert!(!interactive_request(&auto,request,&[],&json!({"user_request":request})),"{request}");
    }
    assert!(!interactive_request(&auto,"hello",&[],&json!({"user_request":"start Auto LocalJournal"})));
}
