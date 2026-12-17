//! Integration tests: spin up the mock OpenAI-compatible chat-completions
//! server (shared via `support`) on a `std::net::TcpListener`, point agent-core
//! at it with `AGENT_*` env vars, spawn the real binary, and assert the emitted
//! event order, the clean exit, and that an approved `write`/`exec` does real
//! filesystem work in a temp workspace. `write` and `exec` wait for an approval, so
//! each test feeds the answer its tool call needs.
mod support;

use protocol::{Event, Request};

use support::{request_from, run_requests, ENV_MODEL, MockServer, Reply, TempWorkspace};

/// The call id the mock server gives every tool call it scripts.
const CALL_ID: &str = "call_write_1";

/// Start one turn and answer the approval the mock's tool call raises.
fn start_and_approve(prompt: &str) -> Vec<Request> {
    vec![
        Request::StartTurn { prompt: prompt.to_string() },
        Request::ApprovalResponse { call_id: CALL_ID.to_string(), approved: true },
    ]
}

#[test]
fn tool_call_then_assistant_text_then_turn_completed() {
    let workspace = TempWorkspace::new("write");
    let mut server = MockServer::start(
        vec![
            Reply { text: None, tool_call: Some(("write", r#"{"path":"notes.txt","content":"hello from agent"}"#)) },
            Reply { text: Some("wrote notes.txt"), tool_call: None },
        ],
        true,
    );

    let (events, status, stdout) = run_requests(workspace.path(), &server.base_url, &start_and_approve("write a note"));

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");

    let expected = [
        // Every launch reports the provider settings it resolved before its first turn.
        Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() },
        Event::TurnStarted { turn_id: 1, prompt: "write a note".to_string() },
        Event::ToolCall {
            turn_id: 1,
            call_id: "call_write_1".to_string(),
            name: "write".to_string(),
            input: r#"{"path":"notes.txt","content":"hello from agent"}"#.to_string(),
        },
        Event::ApprovalRequest {
            turn_id: 1,
            call_id: "call_write_1".to_string(),
            name: "write".to_string(),
            input: r#"{"path":"notes.txt","content":"hello from agent"}"#.to_string(),
        },
        Event::ToolResult { turn_id: 1, call_id: "call_write_1".to_string(), name: "write".to_string(), output: "wrote 16 bytes to notes.txt".to_string() },
        Event::AssistantDelta { turn_id: 1, text: "wrote notes.txt".to_string() },
        Event::FilesChanged { turn_id: 1, files: vec!["notes.txt".to_string()] },
        Event::TurnCompleted { turn_id: 1 },
    ];
    assert_eq!(events, expected, "unexpected event sequence");

    // The write tool did real filesystem work in the temp workspace.
    let written = std::fs::read_to_string(workspace.path().join("notes.txt")).expect("notes.txt should exist");
    assert_eq!(written, "hello from agent");

    // Both completions were requested in streaming mode against the mock model.
    let first_request: serde_json::Value = request_from(&mut server);
    assert_eq!(first_request["model"], "mock-model");
    assert_eq!(first_request["stream"], true);
    assert_eq!(first_request["tools"][0]["function"]["name"], "read");
    assert!(first_request["messages"].as_array().unwrap().iter().any(|message| message["role"] == "user"));

    // The second completion got the tool result fed back as a `tool` message.
    let second_request: serde_json::Value = request_from(&mut server);
    let tool_message = second_request["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["role"] == "tool"))
        .cloned()
        .expect("second request should carry the tool result");
    assert_eq!(tool_message["tool_call_id"], "call_write_1");
    assert_eq!(tool_message["content"], "wrote 16 bytes to notes.txt");
    assert_eq!(second_request["messages"][2]["role"], "assistant");

    server.stop();
}

#[test]
fn exec_tool_round_trips_a_real_command() {
    let workspace = TempWorkspace::new("exec");
    std::fs::write(workspace.path().join("seed.txt"), "seeded contents\n").expect("failed to seed workspace");

    let mut server = MockServer::start(
        vec![
            Reply { text: None, tool_call: Some(("exec", r#"{"command":"cat seed.txt"}"#)) },
            Reply { text: Some("read the file"), tool_call: None },
        ],
        false,
    );

    let (events, status, stdout) = run_requests(workspace.path(), &server.base_url, &start_and_approve("show me the file"));

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events,
        [
            Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() },
            Event::TurnStarted { turn_id: 1, prompt: "show me the file".to_string() },
            Event::ToolCall { turn_id: 1, call_id: CALL_ID.to_string(), name: "exec".to_string(), input: r#"{"command":"cat seed.txt"}"#.to_string() },
            Event::ApprovalRequest { turn_id: 1, call_id: CALL_ID.to_string(), name: "exec".to_string(), input: r#"{"command":"cat seed.txt"}"#.to_string() },
            Event::ToolResult { turn_id: 1, call_id: CALL_ID.to_string(), name: "exec".to_string(), output: "seeded contents".to_string() },
            Event::AssistantDelta { turn_id: 1, text: "read the file".to_string() },
            Event::TurnCompleted { turn_id: 1 },
        ],
        "unexpected event sequence"
    );

    server.stop();
}
