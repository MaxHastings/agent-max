//! Integration test: conversation history persists across `StartTurn` requests,
//! so the second chat-completions request carries the first turn's user prompt
//! and the assistant reply from turn one.

mod support;

use support::{request_from, run_turns, MockServer, Reply, TempWorkspace};

#[test]
fn second_turn_request_carries_the_first_turn_history() {
    let workspace = TempWorkspace::new("history");
    let mut server = MockServer::start(
        vec![
            Reply { text: Some("first reply"), tool_call: None },
            Reply { text: Some("second reply"), tool_call: None },
        ],
        false,
    );

    let (events, status, stdout) =
        run_turns(workspace.path(), &server.base_url, &["remember this phrase", "what did I just say?"]);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert!(
        events.iter().any(|event| matches!(event, protocol::Event::TurnCompleted { turn_id: 2 })),
        "expected both turns to complete, got events {events:?}"
    );

    // Consume the first request, then inspect the second turn's request body.
    let first_request: serde_json::Value = request_from(&mut server);
    let second_request: serde_json::Value = request_from(&mut server);

    // Sanity: the first request only knows about the system prompt and its own prompt.
    let first_messages = first_request["messages"].as_array().expect("first request should carry messages");
    assert!(first_messages.iter().all(|message| message["content"] != serde_json::json!("first reply")));

    let messages = second_request["messages"].as_array().expect("second request should carry messages");

    let saw_user_prompt = messages
        .iter()
        .any(|message| message["role"] == "user" && message["content"] == "remember this phrase");
    assert!(saw_user_prompt, "second request should include the first turn's user prompt, got {messages:?}");

    let saw_assistant_reply = messages
        .iter()
        .any(|message| message["role"] == "assistant" && message["content"] == "first reply");
    assert!(saw_assistant_reply, "second request should include the first turn's assistant reply, got {messages:?}");

    // The second turn's own prompt comes last; the first turn's user message precedes
    // the assistant reply in the history.
    assert_eq!(messages.last().unwrap()["content"], "what did I just say?");

    server.stop();
}
