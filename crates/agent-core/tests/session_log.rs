//! Integration test: session switching inside one launch. Every event is mirrored
//! as NDJSON to `.pi/sessions/<session-id>/events.ndjson` under the workspace root,
//! and a `NewSession` request closes that log, mints a fresh session directory, and
//! answers with `SessionStarted` — leaving the session it switched away from exactly
//! as it recorded it. Reuses the mock SSE server harness from `support`.

mod support;

use std::path::Path;

use protocol::{Event, Request};

use support::{request_from, run_requests, ENV_MODEL, MockServer, Reply, TempWorkspace};

#[test]
fn a_new_session_request_starts_a_second_session_log_in_one_launch() {
    let workspace = TempWorkspace::new("session-switch");

    let mut server = MockServer::start(
        vec![
            Reply { text: Some("first session reply"), tool_call: None },
            Reply { text: Some("second session reply"), tool_call: None },
        ],
        false,
    );

    // One launch: a turn, a session switch, then another turn.
    let (events, status, stdout) = run_requests(
        workspace.path(),
        &server.base_url,
        &[
            Request::StartTurn { prompt: "logged in the first session".to_string() },
            Request::NewSession,
            Request::StartTurn { prompt: "logged in the second session".to_string() },
        ],
    );

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");

    // The switch is announced before the next turn, and names the directory it opened.
    let session_id = match events.iter().position(|event| matches!(event, Event::SessionStarted { .. })) {
        Some(position) => match &events[position] {
            Event::SessionStarted { session_id } => session_id.clone(),
            other => panic!("expected session_started at event {position}, got {other:?}"),
        },
        None => panic!("the launch should have answered new_session with session_started, got {events:?}"),
    };
    assert_eq!(
        events.len(),
        8,
        "the launch's settings report plus the turn events and the switch, got {events:?}"
    );

    let sessions = list_sessions(workspace.path());
    assert_eq!(
        sessions.len(),
        2,
        "one launch plus one switch should hold exactly two session directories, got {sessions:?}"
    );
    assert!(
        sessions.contains(&session_id),
        "session_started should name a session directory, got {session_id:?} in {sessions:?}"
    );

    // The session switched away from keeps only its own turn: no boundary line and
    // no events from after the switch were appended to it.
    let first_session = sessions
        .iter()
        .find(|session| session.as_str() != session_id)
        .expect("the session that was switched away from should still exist");
    assert_eq!(
        read_session_events(workspace.path(), first_session),
        vec![
            // The launch reports its settings into the session it opened at launch.
            Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() },
            Event::TurnStarted { turn_id: 1, prompt: "logged in the first session".to_string() },
            Event::AssistantDelta { turn_id: 1, text: "first session reply".to_string() },
            Event::TurnCompleted { turn_id: 1 },
        ],
        "the first session's log should be untouched by the switch"
    );

    // The new session's log opens with its own boundary, and turn ids keep counting
    // across it instead of restarting.
    assert_eq!(
        read_session_events(workspace.path(), &session_id),
        vec![
            Event::SessionStarted { session_id: session_id.clone() },
            Event::TurnStarted { turn_id: 2, prompt: "logged in the second session".to_string() },
            Event::AssistantDelta { turn_id: 2, text: "second session reply".to_string() },
            Event::TurnCompleted { turn_id: 2 },
        ],
        "the new session's log should open at its boundary and keep turn ids counting"
    );

    // The second completion starts from an empty history: the system prompt is
    // re-seeded and none of the first session's conversation is carried over.
    let _first_request = request_from(&mut server);
    let second_request = request_from(&mut server);
    server.stop();

    let messages = second_request["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("the second completion should carry messages, got {second_request}"));
    assert_eq!(
        messages.len(),
        2,
        "the new session should start from an empty history, got {messages:?}"
    );
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(
        messages[1],
        serde_json::json!({ "role": "user", "content": "logged in the second session" }),
        "the new session's history should hold only its own prompt"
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
