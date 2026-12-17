//! Integration test: every event agent-core emits is also mirrored, in the
//! same order, as NDJSON lines to `.pi/sessions/<session-id>/events.ndjson`
//! under the workspace root, and each process launch mints a distinct session
//! directory. Reuses the mock SSE server harness from `support`.

mod support;

use std::path::Path;

use protocol::Event;

use support::{run_turn, MockServer, Reply, TempWorkspace};

#[test]
fn session_log_mirrors_events_and_each_run_mints_a_new_session() {
    let workspace = TempWorkspace::new("session-log");

    let mut server = MockServer::start(vec![Reply { text: Some("logged reply"), tool_call: None }], false);
    let (events, status, stdout) = run_turn(workspace.path(), &server.base_url, "log this turn");
    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    server.stop();

    assert!(!events.is_empty(), "the turn should have emitted events");

    let first_session = list_sessions(workspace.path());
    assert_eq!(
        first_session.len(),
        1,
        "the first run should mint exactly one session directory, got {first_session:?}"
    );
    let logged = read_session_events(workspace.path(), &first_session[0]);
    assert_eq!(
        logged, events,
        "the session file should parse back as exactly the events the process printed"
    );

    // A second launch in the same workspace mints a distinct session directory.
    let mut second = MockServer::start(vec![Reply { text: Some("second run"), tool_call: None }], false);
    let (second_events, status, stdout) = run_turn(workspace.path(), &second.base_url, "run it again");
    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    second.stop();

    let sessions = list_sessions(workspace.path());
    assert_eq!(
        sessions.len(),
        2,
        "the second run should add a distinct session directory, got {sessions:?}"
    );
    assert_ne!(sessions[0], sessions[1], "session directories must be distinct");

    // The first session's log is untouched, and the new session's log mirrors
    // the second run's printed events.
    assert_eq!(read_session_events(workspace.path(), &first_session[0]), logged);
    let second_session = sessions
        .iter()
        .find(|session| session.as_str() != first_session[0].as_str())
        .expect("a new session directory should exist");
    assert_eq!(
        read_session_events(workspace.path(), second_session),
        second_events,
        "the second session's file should parse back as exactly its printed events"
    );
}

/// Session directory names under `.pi/sessions`, sorted for stable assertions.
fn list_sessions(workspace: &Path) -> Vec<String> {
    let dir = workspace.join(".pi").join("sessions");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .map(|entry| entry.expect("session entry should be readable").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Parse `.pi/sessions/<session>/events.ndjson` back into its `Vec<Event>`.
fn read_session_events(workspace: &Path, session: &str) -> Vec<Event> {
    let file = workspace.join(".pi").join("sessions").join(session).join("events.ndjson");
    let contents = std::fs::read_to_string(&file)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", file.display()));
    contents
        .lines()
        .map(|line| serde_json::from_str::<Event>(line).unwrap_or_else(|err| panic!("bad session line {line:?}: {err}")))
        .collect()
}
