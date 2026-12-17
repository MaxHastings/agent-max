//! Integration test: when the endpoint answers with an HTTP error the turn
//! cannot finish, so agent-core emits a `turn_failed` event on stdout before it
//! exits — and mirrors that same line into the session event log.

mod support;

use std::path::Path;

use protocol::Event;

use support::{MockServer, TempWorkspace};

#[test]
fn http_error_emits_turn_failed_before_the_process_exits() {
    let workspace = TempWorkspace::new("turn-failure");
    let mut server = MockServer::start_failing(500, "mock model exploded");

    let (events, status, stdout) = support::run_turn(workspace.path(), &server.base_url, "boom");

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    server.stop();

    // The launch reports its settings, then the turn starts and fails: no tool rows, no completion.
    assert_eq!(events.len(), 3, "expected config, turn_started then turn_failed, got {events:?}");
    assert_eq!(events[1], Event::TurnStarted { turn_id: 1, prompt: "boom".to_string() });

    match &events[2] {
        Event::TurnFailed { turn_id, error } => {
            assert_eq!(*turn_id, 1, "the failure should name the turn that failed");
            assert!(error.contains("500"), "the failure should name the status, got {error:?}");
            assert!(
                error.contains("mock model exploded"),
                "the failure should carry the endpoint response, got {error:?}"
            );
        }
        other => panic!("expected turn_failed after turn_started, got {other:?}"),
    }

    // The `turn_failed` line went out on stdout, i.e. before the process exited.
    assert!(
        stdout.lines().any(|line| line.starts_with(r#"{"type":"turn_failed""#)),
        "stdout should carry the turn_failed line, got {stdout:?}"
    );

    // The same event is mirrored into the session log by `write_event`.
    assert_eq!(
        session_events(workspace.path()),
        events,
        "the session log should mirror the printed events, failure included"
    );
}

/// Parse the single session's `events.ndjson` under `.pi/sessions` back into events.
fn session_events(workspace: &Path) -> Vec<Event> {
    let dir = workspace.join(".pi").join("sessions");
    let sessions: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .map(|entry| entry.expect("session entry should be readable").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(sessions.len(), 1, "expected exactly one session directory, got {sessions:?}");

    let file = dir.join(&sessions[0]).join("events.ndjson");
    let contents = std::fs::read_to_string(&file)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", file.display()));
    contents
        .lines()
        .map(|line| serde_json::from_str::<Event>(line).unwrap_or_else(|err| panic!("bad session line {line:?}: {err}")))
        .collect()
}
