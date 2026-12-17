//! Integration tests for the per-call approval gate: a destructive tool call emits
//! `approval_request` on stdout and blocks until stdin answers it. An approved call
//! does its real work; a denied one reports "denied by user" to the model and leaves
//! the workspace untouched. Stdin is fed as raw lines, so a test can withhold the
//! answer entirely and check that silence denies.

mod support;

use std::path::Path;

use protocol::{Event, Request};

use support::{run_stdin, MockServer, Reply, TempWorkspace};

/// The call id the mock server gives every tool call it scripts.
const CALL_ID: &str = "call_write_1";

/// The file the scripted write asks for, relative to the temp workspace.
const NOTE: &str = "notes.txt";

/// The arguments the scripted write carries.
const WRITE_INPUT: &str = r#"{"path":"notes.txt","content":"hello from agent"}"#;

/// What the model is told when the operator does not allow the call.
const DENIED: &str = "denied by user";

#[test]
fn an_approved_write_creates_the_file() {
    let workspace = TempWorkspace::new("approved-write");
    let mut server = scripted_write();

    let (events, status, stdout) = launch(workspace.path(), &server.base_url, Some(true));

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        approval_request(&events),
        Some(Event::ApprovalRequest { turn_id: 1, call_id: CALL_ID.to_string(), name: "write".to_string(), input: WRITE_INPUT.to_string() }),
        "the launch should ask about the write before running it, got {events:?}"
    );
    assert_eq!(tool_result(&events), Some("wrote 16 bytes to notes.txt".to_string()));

    // The approved write did real filesystem work in the temp workspace.
    let written = std::fs::read_to_string(workspace.path().join(NOTE)).expect("notes.txt should exist");
    assert_eq!(written, "hello from agent");

    server.stop();
}

#[test]
fn a_denied_write_leaves_the_file_uncreated() {
    let workspace = TempWorkspace::new("denied-write");
    let mut server = scripted_write();

    let (events, status, stdout) = launch(workspace.path(), &server.base_url, Some(false));

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        tool_result(&events),
        Some(DENIED.to_string()),
        "a denial should reach the model as a tool result, got {events:?}"
    );
    assert!(
        !workspace.path().join(NOTE).exists(),
        "a denied write must not touch the workspace, got {events:?}"
    );

    // The turn still finishes: the model was told the call was denied.
    assert!(events.iter().any(|event| matches!(event, Event::TurnCompleted { turn_id: 1 })));

    server.stop();
}

#[test]
fn a_missing_answer_denies_the_write() {
    let workspace = TempWorkspace::new("silent-write");
    let mut server = scripted_write();

    // Stdin carries only the turn: no answer ever arrives, so the call is denied.
    let (events, status, stdout) = launch(workspace.path(), &server.base_url, None);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(approval_request(&events).map(|_| ()), Some(()), "the question should still be asked, got {events:?}");
    assert_eq!(tool_result(&events), Some(DENIED.to_string()));
    assert!(!workspace.path().join(NOTE).exists(), "an unanswered write must not run");

    server.stop();
}

/// A mock server answering two completions: the write the model asks for, then its
/// closing message.
fn scripted_write() -> MockServer {
    MockServer::start(
        vec![
            Reply { text: None, tool_call: Some(("write", WRITE_INPUT)) },
            Reply { text: Some("done"), tool_call: None },
        ],
        false,
    )
}

/// One launch of a turn whose write waits for `approved` — or for nothing at all when
/// `approved` is `None`, which leaves stdin closed with the question unanswered.
fn launch(workspace: &Path, base_url: &str, approved: Option<bool>) -> (Vec<Event>, Option<i32>, String) {
    let mut lines = vec![line(&Request::StartTurn { prompt: "write a note".to_string() })];

    if let Some(approved) = approved {
        lines.push(line(&Request::ApprovalResponse { call_id: CALL_ID.to_string(), approved }));
    }

    run_stdin(workspace, base_url, &lines)
}

/// One request as its NDJSON line.
fn line(request: &Request) -> String {
    serde_json::to_string(request).expect("request serialization")
}

/// The `approval_request` this launch emitted, if any.
fn approval_request(events: &[Event]) -> Option<Event> {
    events
        .iter()
        .find(|event| matches!(event, Event::ApprovalRequest { .. }))
        .cloned()
}

/// The output of the write's tool result.
fn tool_result(events: &[Event]) -> Option<String> {
    events.iter().find_map(|event| match event {
        Event::ToolResult { name, output, .. } if name == "write" => Some(output.clone()),
        _ => None,
    })
}
