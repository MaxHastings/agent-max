//! Durable decision/dispatch records, independent of deletable chat transcripts.
use crate::{
    desk::{DispatchAction, Proposal},
    revision::Revision,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub proposal_id: String,
    pub workspace: String,
    pub session: String,
    pub proposal: Proposal,
    pub outcome: String,
    pub at: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub proposal_id: String,
    pub workspace: String,
    pub session: String,
    pub turn: u64,
    pub action: DispatchAction,
    pub phase: String,
    pub at: u64,
    pub check: Option<Check>,
    pub commit: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub command: Option<String>,
    pub passed: Option<bool>,
    pub revision: Option<Revision>,
    #[serde(default)]
    pub committed_revision: Option<Revision>,
}
fn append<T: Serialize>(root: &Path, name: &str, item: &T) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(name);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::other("Invalid Desk journal"));
    }
    let mut bytes = serde_json::to_vec(item)?;
    bytes.push(b'\n');
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&bytes)?;
    file.sync_data()
}
fn read<T: serde::de::DeserializeOwned>(root: &Path, name: &str) -> Vec<T> {
    let path = root.join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return vec![];
    }
    fs::File::open(path)
        .ok()
        .map(|f| {
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect()
        })
        .unwrap_or_default()
}
pub fn record_decision(root: &Path, item: &Decision) -> std::io::Result<()> {
    append(root, "decisions.ndjson", item)
}
pub fn record_run(root: &Path, item: &Run) -> std::io::Result<()> {
    append(root, "runs.ndjson", item)
}
pub fn decisions(root: &Path) -> Vec<Decision> {
    read(root, "decisions.ndjson")
}
pub fn runs(root: &Path) -> Vec<Run> {
    read(root, "runs.ndjson")
}
/// Latest durable outcome wins for each proposal; queued authorization survives
/// deleting a conversation or restarting the GUI.
pub fn queued_directions(root: &Path) -> Vec<Decision> {
    let mut latest = std::collections::BTreeMap::new();
    for item in decisions(root) {
        latest.insert(item.proposal_id.clone(), item);
    }
    latest
        .into_values()
        .filter(|d| {
            d.outcome == crate::desk::QUEUED_DIRECTION
                && matches!(d.proposal, Proposal::Direction { .. })
        })
        .collect()
}
pub fn workspace_history(
    root: &Path,
    workspace: &Path,
    evidence_id: Option<u64>,
) -> serde_json::Value {
    let workspace = workspace.to_string_lossy();
    let evidence=crate::evidence::read(root).into_iter().filter(|r|r.workspace==workspace&&evidence_id.is_none_or(|id|id==r.id))
        .map(|r|if evidence_id.is_some(){serde_json::to_value(&r).unwrap_or_default()}else{
            serde_json::json!({"id":r.id,"at":r.at,"head":r.snapshot.head,"dirty":r.snapshot.dirty,"commits":r.snapshot.commits,"verification":r.snapshot.verification})
        }).collect::<Vec<_>>();
    let decisions = decisions(root)
        .into_iter()
        .filter(|d| d.workspace == workspace)
        .collect::<Vec<_>>();
    let runs = runs(root)
        .into_iter()
        .filter(|r| r.workspace == workspace)
        .collect::<Vec<_>>();
    serde_json::json!({"observations":evidence,"human_or_standing_decisions":decisions,"actual_linked_runs":runs})
}

#[test]
fn queued_direction_survives_restart_and_stale_document_refuses_overwrite() {
    let root = std::env::temp_dir().join(format!(
        "desk-queue-{}-{}",
        std::process::id(),
        crate::evidence::timestamp()
    ));
    let desk = root.join("desk");
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let original = "## Goal\nOriginal";
    std::fs::write(
        workspace.join(crate::direction::AUTHORITATIVE_FILE),
        original,
    )
    .unwrap();
    let expected = crate::direction::snapshot(&workspace).unwrap();
    let approved = "## Goal\nApproved later";
    let proposal = Proposal::Direction {
        workspace: workspace.display().to_string(),
        content: approved.into(),
        summary: "approved".into(),
        expected: expected.authoritative.clone(),
        expected_legacy: expected.legacy.clone(),
    };
    let mut decision = Decision {
        proposal_id: "q1".into(),
        workspace: workspace.display().to_string(),
        session: "chat".into(),
        proposal,
        outcome: crate::desk::QUEUED_DIRECTION.into(),
        at: 1,
    };
    record_decision(&desk, &decision).unwrap();
    assert_eq!(queued_directions(&desk), vec![decision.clone()]); // a fresh reader sees authorization
    assert_eq!(
        crate::direction::read_authoritative(&workspace)
            .unwrap()
            .as_deref(),
        Some(original)
    );
    crate::direction::write_snapshot(&workspace, &expected, "Independent worker edit").unwrap();
    assert!(crate::direction::write_snapshot(&workspace, &expected, approved).is_err());
    assert_eq!(
        crate::direction::read_authoritative(&workspace)
            .unwrap()
            .as_deref(),
        Some("Independent worker edit")
    );
    decision.outcome = "Not saved: Direction changed. Review again.".into();
    record_decision(&desk, &decision).unwrap();
    assert!(queued_directions(&desk).is_empty());
    std::fs::remove_dir_all(root).unwrap();
}
