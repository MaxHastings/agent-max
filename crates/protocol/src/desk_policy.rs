//! Persisted Desk review policy. Permissions are explicit, project-scoped and fail closed.
use crate::{desk::DispatchAction, evidence::Observation};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Error, Write},
    path::{Path, PathBuf},
};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub enabled: bool,
    pub interval_minutes: u64,
    pub grants: Vec<Grant>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 60,
            grants: vec![],
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    #[serde(default)]
    pub id: String,
    pub workspace: String,
    pub action: DispatchAction,
    pub expected_direction: Option<String>,
    pub prompt: Option<String>,
    #[serde(default)]
    pub editable_paths: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewState {
    pub observed_through: u64,
    pub last_review_at: u64,
    pub attempts: Vec<DispatchReceipt>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchReceipt {
    #[serde(default)]
    pub grant_id: String,
    pub workspace: String,
    pub action: DispatchAction,
    pub evidence_id: u64,
    pub approval_id: String,
}
pub fn load<T: serde::de::DeserializeOwned + Default>(root: &Path, name: &str) -> T {
    let path = root.join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return T::default();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}
pub fn save<T: Serialize>(root: &Path, name: &str, value: &T) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    let dest = root.join(name);
    if dest.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(Error::other("Invalid Desk policy file"));
    }
    let tmp = root.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(&serde_json::to_vec_pretty(value)?)?;
        f.sync_all()?;
        fs::rename(&tmp, dest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
impl Policy {
    pub fn due(&self, state: &ReviewState, evidence: &[Observation], now: u64) -> bool {
        self.enabled
            && !evidence.is_empty()
            && (evidence.iter().any(|x| x.id > state.observed_through)
                || now.saturating_sub(state.last_review_at)
                    >= self.interval_minutes.max(1).saturating_mul(60))
    }
    pub fn grant_for(
        &self,
        path: &Path,
        action: DispatchAction,
        prompt: Option<&str>,
        observation: &Observation,
        state: &ReviewState,
    ) -> Option<Grant> {
        if !self.enabled || observation.workspace != path.to_string_lossy() {
            return None;
        }
        // Read-only dispatch is one per observation. Task and Auto grants bind the
        // full direction revision and are consumed under any approval ID.
        let grant = self.grants.iter().find(|g| {
            g.workspace == observation.workspace
                && g.action == action
                && match action {
                    DispatchAction::Build | DispatchAction::Maintain => prompt.is_none(),
                    DispatchAction::Verify|DispatchAction::Complete=>false,
                    DispatchAction::Task | DispatchAction::Auto => {
                        g.expected_direction.is_some()
                            && g.expected_direction
                                == crate::direction::read_authoritative(path).ok().flatten()
                            && g.prompt.as_deref() == prompt
                    }
                }
        })?;
        if state.attempts.iter().any(|r| {
            r.workspace == grant.workspace
                && r.action == action
                && (r.evidence_id == observation.id
                    || (matches!(action, DispatchAction::Task | DispatchAction::Auto)
                        && r.grant_id == grant.id))
        }) {
            return None;
        }
        Some(grant.clone())
    }
}
pub fn from_ui(value: &serde_json::Value, known: &[PathBuf]) -> Result<Policy, String> {
    let enabled = value["enabled"].as_bool().unwrap_or(false);
    let interval_minutes = value["interval_minutes"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("Choose a positive review interval.")?;
    let mut grants = Vec::new();
    for row in value["grants"].as_array().into_iter().flatten() {
        let workspace = row["workspace"].as_str().ok_or("Missing workspace")?;
        let path = PathBuf::from(workspace);
        if !known.contains(&path) {
            return Err("A permission refers to an unknown workspace.".into());
        }
        let action: DispatchAction =
            serde_json::from_value(row["action"].clone()).map_err(|_| "Invalid action")?;
        if grants
            .iter()
            .any(|g: &Grant| g.workspace == workspace && g.action == action)
        {
            return Err("Duplicate grant".into());
        }
        let prompt = row["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let editable_paths: Vec<String> = row["editable_paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str().map(str::to_owned))
            .collect();
        let expected_direction = match action {
            DispatchAction::Task | DispatchAction::Auto => {
                if (action == DispatchAction::Task) != prompt.is_some() {
                    return Err(
                        "Task grant requires an exact prompt; Auto does not use a prompt.".into(),
                    );
                }
                if action == DispatchAction::Auto
                    && crate::milestones::read_from(&path)
                        .and_then(|p| p.active().cloned())
                        .is_none()
                {
                    return Err("Auto needs a CURRENT milestone.".into());
                }
                let current = crate::direction::read_authoritative(&path)
                    .map_err(|e| e.to_string())?
                    .ok_or("An edit grant requires saved direction.")?;
                if row["expected_direction"].as_str() != Some(current.as_str()) {
                    return Err("Direction changed. Reopen Settings and review the grant.".into());
                }
                if crate::task_scope::verify_command(&current).is_none() {
                    return Err(
                        "Scoped editing requires a Verify Command in Project Direction.".into(),
                    );
                }
                crate::task_scope::validate_paths(&path, &editable_paths)?;
                Some(current)
            }
            DispatchAction::Verify|DispatchAction::Complete=>return Err("Verify requires a foreground request, not a standing grant.".into()),
            _ => None,
        };
        grants.push(Grant {
            id: format!(
                "{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                grants.len()
            ),
            workspace: workspace.into(),
            action,
            expected_direction,
            prompt,
            editable_paths,
        });
    }
    Ok(Policy {
        enabled,
        interval_minutes,
        grants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_deduplicates_reviews_and_rejects_stale_scopes() {
        let root = std::env::temp_dir().join(format!("desk-policy-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        let root = root.canonicalize().unwrap();
        let direction="## Goal\nBuild\n## Verify Command\ntrue\n## Milestones\n### Milestone 1 (CURRENT): Test\nExit criteria: Saved check passes\n";
        fs::write(root.join("PROJECT_DIRECTION.md"), direction).unwrap();
        let policy=from_ui(&serde_json::json!({"enabled":true,"interval_minutes":60,"grants":[
            {"workspace":root,"action":"maintain"},
            {"workspace":root,"action":"task","prompt":"Fix bug","expected_direction":direction,"editable_paths":["src/"]},
            {"workspace":root,"action":"auto","expected_direction":direction,"editable_paths":["src/"]}
        ]}),std::slice::from_ref(&root)).unwrap();
        let observation = Observation {
            id: 1,
            at: 1,
            workspace: root.display().to_string(),
            snapshot: crate::evidence::snapshot(&root),
        };
        let mut state = ReviewState::default();
        assert!(policy.due(&state, std::slice::from_ref(&observation), 1));
        state.observed_through = 1;
        state.last_review_at = 1;
        assert!(!policy.due(&state, std::slice::from_ref(&observation), 2));
        assert!(policy.due(&state, std::slice::from_ref(&observation), 3601));
        assert!(policy
            .grant_for(&root, DispatchAction::Maintain, None, &observation, &state)
            .is_some());
        assert!(policy
            .grant_for(
                &root,
                DispatchAction::Task,
                Some("Fix bug"),
                &observation,
                &state
            )
            .is_some());
        assert!(policy
            .grant_for(
                &root,
                DispatchAction::Task,
                Some("Fix everything"),
                &observation,
                &state
            )
            .is_none());
        assert!(policy
            .grant_for(&root, DispatchAction::Auto, None, &observation, &state)
            .is_some());
        state.attempts.push(DispatchReceipt {
            grant_id: policy.grants[0].id.clone(),
            workspace: observation.workspace.clone(),
            action: DispatchAction::Maintain,
            evidence_id: 1,
            approval_id: "id".into(),
        });
        assert!(policy
            .grant_for(&root, DispatchAction::Maintain, None, &observation, &state)
            .is_none());
        fs::write(
            root.join("PROJECT_DIRECTION.md"),
            direction.replace("Build", "Changed goal"),
        )
        .unwrap();
        assert!(policy
            .grant_for(
                &root,
                DispatchAction::Task,
                Some("Fix bug"),
                &observation,
                &state
            )
            .is_none());
        assert!(policy
            .grant_for(&root, DispatchAction::Auto, None, &observation, &state)
            .is_none());
        save(&root, "policy.json", &policy).unwrap();
        save(&root, "review.json", &state).unwrap();
        assert_eq!(load::<Policy>(&root, "policy.json"), policy);
        assert_eq!(load::<ReviewState>(&root, "review.json"), state);
        fs::remove_dir_all(root).unwrap();
    }
}
