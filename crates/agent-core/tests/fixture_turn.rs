//! The first vertical slice, end to end: one turn against the checked-in recorded
//! provider fixtures in `fixtures/read_turn`, with the single `read` tool, asserted
//! as typed session events over `protocol`.
//!
//! The recordings are served by the same `fixture-server` binary a human runs to
//! launch the GUI against them, so a green run here is the same conversation the
//! window shows: the prompt, the tool line, and the closing assistant message.

mod support;

use std::path::{Path, PathBuf};

use protocol::Event;

use support::{run_turn, run_turns, ENV_MODEL, FixtureServer, TempWorkspace};

/// The file the recording asks the agent to read.
const FIXTURE_FILE: &str = "verification-input.txt";

/// The tool-call arguments the recording streams.
const TOOL_INPUT: &str = r#"{"path":"verification-input.txt"}"#;

/// The call id the recording gives the tool call.
const CALL_ID: &str = "call_read_1";

/// The assistant message the closing recording streams, one delta at a time.
const FINAL_DELTAS: [&str; 2] = ["The fixture says", " the harness reads then writes."];

/// The checked-in recordings the fixture server serves by default.
fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/read_turn")
}

/// The workspace's checked-in verification file the recordings read.
fn fixture_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../verification-input.txt")
}

/// Seed a workspace with the file the recordings read.
fn seed(contents: &[u8], label: &str) -> TempWorkspace {
    let workspace = TempWorkspace::new(label);
    std::fs::write(workspace.path().join(FIXTURE_FILE), contents).expect("failed to seed the workspace");
    workspace
}

/// One turn: the model reads the verification file, then closes with its message.
#[test]
fn one_turn_reads_a_file_and_ends_with_the_assistant_message() {
    let contents = std::fs::read(fixture_source()).expect("failed to read the checked-in verification file");
    let workspace = seed(&contents, "fixture-turn");

    let mut server = FixtureServer::start(&fixture_dir());
    let (events, status, stdout) = run_turn(workspace.path(), server.base_url(), "read the file and summarise it");

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events,
        [
            // Every launch reports the provider settings it resolved before its first turn.
            Event::Config { base_url: server.base_url().to_string(), model: ENV_MODEL.to_string() },
            Event::TurnStarted { turn_id: 1, prompt: "read the file and summarise it".to_string() },
            Event::ToolCall {
                turn_id: 1,
                call_id: CALL_ID.to_string(),
                name: "read".to_string(),
                input: TOOL_INPUT.to_string(),
            },
            Event::ToolResult {
                turn_id: 1,
                call_id: CALL_ID.to_string(),
                name: "read".to_string(),
                output: String::from_utf8_lossy(&contents).into_owned(),
            },
            Event::AssistantDelta { turn_id: 1, text: FINAL_DELTAS[0].to_string() },
            Event::AssistantDelta { turn_id: 1, text: FINAL_DELTAS[1].to_string() },
            Event::TurnCompleted { turn_id: 1 },
        ],
        "unexpected event sequence"
    );

    // The two deltas are the whole assistant message the window shows as one row.
    let message: String = events
        .iter()
        .filter_map(|event| match event {
            Event::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(message, FINAL_DELTAS.concat());

    server.stop();
}

/// The recordings cycle, so a second prompt in one launch replays the same turn under
/// the next turn id: what the window shows when the operator sends twice.
#[test]
fn a_second_prompt_replays_the_recordings_under_the_next_turn_id() {
    let contents = std::fs::read(fixture_source()).expect("failed to read the checked-in verification file");
    let workspace = seed(&contents, "fixture-turn-twice");

    let mut server = FixtureServer::start(&fixture_dir());
    let (events, status, stdout) = run_turns(workspace.path(), server.base_url(), &["read the file", "and again"]);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");

    let output = String::from_utf8_lossy(&contents).into_owned();
    assert_eq!(
        events,
        [
            Event::Config { base_url: server.base_url().to_string(), model: ENV_MODEL.to_string() },
            Event::TurnStarted { turn_id: 1, prompt: "read the file".to_string() },
            Event::ToolCall { turn_id: 1, call_id: CALL_ID.to_string(), name: "read".to_string(), input: TOOL_INPUT.to_string() },
            Event::ToolResult { turn_id: 1, call_id: CALL_ID.to_string(), name: "read".to_string(), output: output.clone() },
            Event::AssistantDelta { turn_id: 1, text: FINAL_DELTAS[0].to_string() },
            Event::AssistantDelta { turn_id: 1, text: FINAL_DELTAS[1].to_string() },
            Event::TurnCompleted { turn_id: 1 },
            Event::TurnStarted { turn_id: 2, prompt: "and again".to_string() },
            Event::ToolCall { turn_id: 2, call_id: CALL_ID.to_string(), name: "read".to_string(), input: TOOL_INPUT.to_string() },
            Event::ToolResult { turn_id: 2, call_id: CALL_ID.to_string(), name: "read".to_string(), output: output.clone() },
            Event::AssistantDelta { turn_id: 2, text: FINAL_DELTAS[0].to_string() },
            Event::AssistantDelta { turn_id: 2, text: FINAL_DELTAS[1].to_string() },
            Event::TurnCompleted { turn_id: 2 },
        ],
        "unexpected event sequence"
    );

    server.stop();
}
