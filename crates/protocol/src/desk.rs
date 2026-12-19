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
pub struct ConversationAssessment {pub intent:SpeechAct,pub holds:Vec<ConversationHold>,pub lift_for:Vec<String>,#[serde(default)] pub evidence_for:Vec<String>,#[serde(default)] pub action_for:Vec<String>,#[serde(default)] pub evidence_needs:Vec<EvidenceNeed>,#[serde(default)] pub portfolio_status:bool,#[serde(default)] pub readback:bool,#[serde(default)] pub planning_for:Vec<String>,#[serde(default)] pub stop_for:Vec<String>,#[serde(default,skip_serializing_if="Option::is_none")] pub reply:Option<String>,#[serde(default,skip_serializing_if="Option::is_none")] pub reaction:Option<String>}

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
    specs.push(json!({"type":"function","function":{"name":"verify_workspace","description":"Run the existing saved verification check when specifically asked to check/test without edits. No model edits or commit.","parameters":{"type":"object","properties":{"workspace":{"type":"string"}},"required":["workspace"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"stop_workspace","description":"Request immediate Stop of one exact known running workspace; no rollback and no broad cancellation. Use when the human asks to stop or cancel that workspace, even if they also want to discuss something else. Rust validates the target and returns the actual result.","parameters":{"type":"object","properties":{"workspace":{"type":"string","description":"Exact registered workspace path"}},"required":["workspace"],"additionalProperties":false}}}));
    specs.push(json!({"type":"function","function":{"name":"answer_decision","description":"Continue the exact pending linked Build after the human has chosen each product option. Use the job ID and question/option numbers from its outcome. Do not guess choices.","parameters":{"type":"object","properties":{"job_id":{"type":"string"},"answers":{"type":"array","items":{"type":"object","properties":{"question":{"type":"integer","minimum":1},"option":{"type":"integer","minimum":1}},"required":["question","option"],"additionalProperties":false}}},"required":["job_id","answers"],"additionalProperties":false}}}));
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
    if !known_workspaces().contains(&target) || (matches!(name,"work_on_project"|"plan_project"|"verify_workspace"|"append_milestone") && Path::new(&raw)!=target) {
        return Err("Unknown workspace".into());
    }
    let workspace = target.to_string_lossy().into_owned();
    match name {
        "propose_self_update" if is_agent_max_workspace(&target) => Ok(Proposal::SelfUpdate {
            workspace,
            expected_revision: crate::revision::capture(&target)
                .ok_or("Cannot identify candidate source")?,
        }),
        "append_milestone" => append_milestone(&target,&field("title")?,&field("exit_criteria")?).ok_or("Cannot append that milestone to current Direction".into()),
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
        "propose_workspace_dispatch" | "work_on_project" | "plan_project" | "verify_workspace" => {
            let action: DispatchAction = match name { "work_on_project"=>DispatchAction::Complete,"plan_project"=>match args["purpose"].as_str(){None|Some("roadmap")=>DispatchAction::Build,Some("review")=>DispatchAction::Maintain,_=>return Err("Invalid planning purpose".into())},"verify_workspace"=>DispatchAction::Verify,_=>serde_json::from_value(args["action"].clone()).map_err(|_|"Unknown dispatch action")? };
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
pub fn append_milestone(target:&Path,title:&str,criteria:&str) -> Option<Proposal> {
    let state=crate::direction::snapshot(target).ok()?;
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
