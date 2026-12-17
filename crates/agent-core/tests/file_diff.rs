//! Per-file diff review, end to end: one fixture turn whose `write` replaces a file that
//! already existed. The write is destructive, so it waits for the operator's answer like
//! any `write`; once allowed, the turn reports the file's old-vs-new change as a
//! `file_diff` event on stdout and records the same line in the session's
//! `events.ndjson` — the log the window replays when it is relaunched.

mod support;

use std::path::{Path, PathBuf};

use protocol::{Event, Request};

use support::{run_requests, FixtureServer, TempWorkspace};

/// The file the recording overwrites.
const FIXTURE_FILE: &str = "verification-input.txt";

/// What the file holds before the turn: the checked-in verification fixture's shape.
const BEFORE: &str = "pi verification fixture\nline two: the harness reads then writes\nline three: end of fixture\n";

/// What the recording writes over it: one line changed.
const AFTER: &str = "pi verification fixture\nline two: the harness writes then reviews the diff\nline three: end of fixture\n";

/// The call id the recording gives the tool call.
const CALL_ID: &str = "call_write_1";

/// The checked-in recordings this turn is driven by.
fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/write_turn")
}

#[test]
fn a_write_over_an_existing_file_records_its_diff_and_the_session_log() {
    let workspace = TempWorkspace::new("file-diff");
    std::fs::write(workspace.path().join(FIXTURE_FILE), BEFORE).expect("failed to seed the workspace");

    let mut server = FixtureServer::start(&fixture_dir());
    let (events, status, stdout) = run_requests(
        workspace.path(),
        server.base_url(),
        &[
            Request::StartTurn { prompt: "rewrite the fixture".to_string() },
            // `write` is destructive: the call runs only once the operator allows it.
            Request::ApprovalResponse { call_id: CALL_ID.to_string(), approved: true },
        ],
    );

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");

    // The overwrite itself reached the disk.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join(FIXTURE_FILE)).expect("the fixture should exist"),
        AFTER,
        "the approved write should have replaced the file"
    );

    let result = tool_result(&events).expect("the write should report a tool result");
    assert_eq!(result, format!("wrote {} bytes to {}", AFTER.len(), FIXTURE_FILE));

    let (turn_id, path, diff) = file_diff(&events).expect("a write over an existing file should report a diff");
    assert_eq!(turn_id, 1, "the diff belongs to the turn that wrote it");
    assert_eq!(path, FIXTURE_FILE, "the diff should name the file it changed");
    assert!(diff.contains(&format!("--- a/{FIXTURE_FILE}")), "the old side should be named: {diff}");
    assert!(diff.contains(&format!("+++ b/{FIXTURE_FILE}")), "the new side should be named: {diff}");
    assert!(diff.contains("-line two: the harness reads then writes"), "the removed line is missing: {diff}");
    assert!(
        diff.contains("+line two: the harness writes then reviews the diff"),
        "the added line is missing: {diff}"
    );

    // The review copy comes after the write it describes, so the timeline reads in order.
    let result_at = index_of_tool_result(&events);
    let diff_at = events.iter().position(|event| matches!(event, Event::FileDiff { .. }));
    assert!(matches!(diff_at, Some(at) if at > result_at), "the diff should follow its tool result: {events:?}");

    // The same line is in the session log the window replays on relaunch.
    let recorded = recorded_lines(workspace.path());
    let replayed: Vec<Event> = recorded
        .iter()
        .filter_map(|line| serde_json::from_str::<Event>(line).ok())
        .collect();
    assert_eq!(
        replayed.iter().find(|event| matches!(event, Event::FileDiff { .. })),
        Some(&Event::FileDiff { turn_id: 1, path: FIXTURE_FILE.to_string(), diff: diff.clone() }),
        "the recorded log should carry the same diff, got {recorded:?}"
    );

    server.stop();
}

/// The output of the write's tool result.
fn tool_result(events: &[Event]) -> Option<String> {
    events.iter().find_map(|event| match event {
        Event::ToolResult { name, output, .. } if name == "write" => Some(output.clone()),
        _ => None,
    })
}

/// The position of the write's tool result, for checking the diff follows it.
fn index_of_tool_result(events: &[Event]) -> usize {
    events
        .iter()
        .position(|event| matches!(event, Event::ToolResult { name, .. } if name == "write"))
        .expect("the write should report a tool result")
}

/// The diff this launch reported for the file it wrote.
/// The diff this launch reported: its turn id, the file's path, and the diff text.
fn file_diff(events: &[Event]) -> Option<(u64, String, String)> {
    events.iter().find_map(|event| match event {
        Event::FileDiff { turn_id, path, diff, .. } => Some((*turn_id, path.clone(), diff.clone())),
        _ => None,
    })
}

/// The NDJSON lines the launch recorded in the most recent session directory.
fn recorded_lines(workspace: &Path) -> Vec<String> {
    let sessions = workspace.join(".pi").join("sessions");
    let mut ids: Vec<String> = std::fs::read_dir(&sessions)
        .unwrap_or_else(|err| panic!("the launch should have recorded a session under {}: {err}", sessions.display()))
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();

    let latest = ids.pop().expect("the session directories should hold one entry");
    std::fs::read_to_string(sessions.join(&latest).join("events.ndjson"))
        .unwrap_or_else(|err| panic!("failed to read the session log for {latest}: {err}"))
        .lines()
        .map(str::to_string)
        .collect()
}
