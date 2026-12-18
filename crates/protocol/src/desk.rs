//! Desk workspace identity and no-op proposal validation shared by the worker and GUI.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
pub fn registered_workspace(path:&Path)->bool{
    let Some(home)=std::env::var_os("HOME")else{return false;};
    let list:Vec<String>=std::fs::read_to_string(PathBuf::from(home).join(".pi/workspaces.json")).ok()
        .and_then(|s|serde_json::from_str(&s).ok()).unwrap_or_default();
    list.iter().any(|p|PathBuf::from(p).canonicalize().ok().as_deref()==Some(path))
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
            Self::Direction { workspace, .. }
            | Self::Dispatch { workspace, .. }
            | Self::SelfUpdate { workspace, .. } => workspace,
        }
    }

    /// Revalidate the exact canonical target when the human approves.
    pub fn target(&self) -> Result<PathBuf, String> {
        let path = PathBuf::from(self.workspace());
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

pub fn tool_specs() -> Vec<Value> {
    let workspace = json!({"type":"string","description":"Exact absolute workspace path from the observed status list."});
    vec![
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
