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
        json!({"type":"function","function":{"name":"react","description":"Acknowledge the current user's message with one emoji instead of a text reply, only when that is the complete conversational response (e.g. thanks or a joke). Never use to approve, confirm work, answer a question, or substitute for a needed reply. Use as the only tool call.","parameters":{"type":"object","properties":{"emoji":{"type":"string","enum":["👍","❤️","😂","🎉","🙌","🙂"]}},"required":["emoji"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_create","description":"After the user wants a new project, propose a NEW folder directly under their Documents, initialize an empty Git repository, save initial PROJECT_DIRECTION.md, register it and optionally start read-only Build. No changes happen until one explicit approval. Do not use for existing folders.","parameters":{"type":"object","properties":{"name":{"type":"string","description":"Single new folder name, not a path"},"direction":{"type":"string","description":"Exact initial PROJECT_DIRECTION.md, concise goal; include a Verify Command only when known, not invented"},"start_build":{"type":"boolean","description":"Whether to immediately begin read-only Build discovery after approval"}},"required":["name","direction","start_build"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_self_update","description":"Propose preparing a verified candidate of Agent Max from the known Agent Max source workspace. Does not build, replace or restart anything. The operator must approve the candidate build and explicitly install the verified result.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"workspace_history","description":"Read observed historical Git/check outcomes and approved/rejected Desk decisions for a known workspace. Optional evidence_id fetches one full recorded observation.","parameters":{"type":"object","properties":{"workspace":workspace,"evidence_id":{"type":"integer"}},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"inspect_workspace","description":"Read only the current Git facts, direction and actual historical verification evidence of a known workspace. No source files, secrets, edits or commands.","parameters":{"type":"object","properties":{"workspace":workspace},"required":["workspace"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_direction_update","description":"Propose replacement PROJECT_DIRECTION.md for a known workspace. Does not write it. Human approval comes first.","parameters":{"type":"object","properties":{"workspace":workspace,"content":{"type":"string","description":"Exact complete replacement document"},"summary":{"type":"string","description":"Why the direction should change"}},"required":["workspace","content","summary"],"additionalProperties":false}}}),
        json!({"type":"function","function":{"name":"propose_workspace_dispatch","description":"Propose a Build, Maintain, a task or Auto for a known workspace. Does not dispatch it. Human approval comes first.","parameters":{"type":"object","properties":{"workspace":workspace,"action":{"type":"string","enum":["build","maintain","task","auto"]},"prompt":{"type":"string","description":"Optional focus; required for task"}},"required":["workspace","action"],"additionalProperties":false}}}),
    ]
}

pub fn proposal_from_tool(name: &str, args: &Value) -> Result<Proposal, String> {
    let field = |key: &str| {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("Missing {key}"))
    };
    if name == "propose_workspace_create" {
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
        "propose_workspace_dispatch" => {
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
        ("investigate ", DispatchAction::Maintain),
        ("maintain ", DispatchAction::Maintain),
        ("review ", DispatchAction::Maintain),
        ("audit ", DispatchAction::Maintain),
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
        matches!(direct_read_only("Investigate Gather reconnect problems",&known),Some(Proposal::Dispatch{action:DispatchAction::Maintain,prompt:Some(focus),..}) if focus=="reconnect problems")
    );
    assert!(direct_read_only("What about Gather?", &known).is_none());
    assert!(direct_read_only("Deploy Gather", &known).is_none());
    assert!(direct_read_only("Investigate unknown", &known).is_none());
    let duplicate = vec![PathBuf::from("/one/Gather"), PathBuf::from("/two/Gather")];
    assert!(direct_read_only("Review Gather", &duplicate).is_none());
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
