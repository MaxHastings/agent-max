//! Integration test: reopening a past session inside one launch. `NewSession` mints a
//! fresh session and appends to it, then `OpenSession` re-opens the older session
//! directory: its recorded lines replay into the conversation history, so the next turn
//! continues that session — not the most recent one — and the launch announces the
//! switch with `SessionStarted`. Reuses the mock SSE server harness from `support`.

mod support;

use std::path::Path;

use protocol::{Event, Request};

use support::{request_from, run_requests, ENV_MODEL, MockServer, Reply, TempWorkspace};

#[test]
fn opening_an_older_session_id_rebuilds_its_events_into_history() {
    let workspace = TempWorkspace::new("open-session");

    let mut server = MockServer::start(
        vec![
            Reply { text: Some("first session reply"), tool_call: None },
            Reply { text: Some("second session reply"), tool_call: None },
            Reply { text: Some("third session reply"), tool_call: None },
        ],
        false,
    );

    // One launch: a turn in a fresh session, a switch, then a turn in the second session.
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
    assert!(
        events.iter().any(|event| matches!(event, Event::SessionStarted { .. })),
        "the first launch should announce its switch, got {events:?}"
    );

    // Two session directories now exist: the older one holds the first session's turn.
    let sessions = list_sessions(workspace.path());
    assert_eq!(sessions.len(), 2, "one launch plus one switch should hold two sessions, got {sessions:?}");
    let older = sessions.first().cloned().expect("the older session should exist");
    let newer = sessions.last().cloned().expect("the newer session should exist");
    assert_ne!(older, newer, "the two sessions should be distinct, got {sessions:?}");

    // A second launch re-opens the older session and continues it with one turn.
    let (events, status, stdout) = run_requests(
        workspace.path(),
        &server.base_url,
        &[
            Request::OpenSession { session_id: older.clone() },
            Request::StartTurn { prompt: "continue the first session".to_string() },
        ],
    );
    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events,
        vec![
            // Every launch reports the settings it resolved before any request.
            Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() },
            Event::SessionStarted { session_id: older.clone() },
            Event::TurnStarted { turn_id: 3, prompt: "continue the first session".to_string() },
            Event::AssistantDelta { turn_id: 3, text: "third session reply".to_string() },
            Event::TurnCompleted { turn_id: 3 },
        ],
        "the launch should answer open_session with session_started and then run its turn"
    );

    // The turn's request carries the older session's recorded conversation, seeded with
    // the system prompt, and none of the newer session's. The two turns of the first
    // launch are recorded ahead of it, so they are consumed first.
    let _first_launch_turn = request_from(&mut server);
    let _second_launch_turn = request_from(&mut server);
    let chat_request = request_from(&mut server);
    server.stop();

    let messages = chat_request["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("the completion should carry messages, got {chat_request}"));
    assert_eq!(messages[0]["role"], "system", "the reopened history should carry the system prompt, got {messages:?}");

    assert!(
        messages.iter().any(|message| message["role"] == "user" && message["content"] == "logged in the first session"),
        "the reopened history should carry the older session's prompt, got {messages:?}"
    );
    assert!(
        messages.iter().any(|message| message["role"] == "assistant" && message["content"] == "first session reply"),
        "the reopened history should carry the older session's reply, got {messages:?}"
    );
    assert!(
        messages.iter().all(|message| message["content"] != "logged in the second session"),
        "the newer session's conversation must not leak into the reopened session, got {messages:?}"
    );
    assert_eq!(messages.last().unwrap()["content"], "continue the first session");
}

/// Session directory names under `.pi/sessions`, sorted oldest first.
fn list_sessions(workspace: &Path) -> Vec<String> {
    let dir = workspace.join(".pi").join("sessions");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .map(|entry| entry.expect("session entry should be readable").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
