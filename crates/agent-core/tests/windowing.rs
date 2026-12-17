//! Integration test: a session driven past its context byte budget. The requests the agent
//! posts are windowed — whole oldest turns drop off the front, the system prompt and the
//! current prompt always travel, and an assistant `tool_calls` message never travels without
//! the `tool` results that answer it — while the session's `events.ndjson` still records every
//! line the launch emitted, dropped turns included.

mod support;

use std::path::{Path, PathBuf};

use protocol::Event;

use support::{request_from, run_turns_with_env, MockServer, Reply, TempWorkspace};

/// The byte budget this launch windowed its requests to.
const BUDGET: usize = 2_000;

/// The file turn two's tool call reads.
const NOTES: &str = "notes.txt";

/// Turn one's prompt: long enough that its turn alone outweighs the budget, so it is the turn
/// that has to fall off the front.
const FIRST_PROMPT: &str = concat!(
    "record the long preamble that has to be forgotten later: ",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb ",
    "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc ",
    "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd ",
    "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee ",
    "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff ",
    "gggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg ",
    "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh ",
    "iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii ",
    "jjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjjj ",
    "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk ",
    "llllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllll ",
    "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm ",
    "nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn ",
    "oooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooooo ",
    "pppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppppp ",
);

/// The prompts of the turns after the first, each short enough to travel together.
const SECOND_PROMPT: &str = "read notes.txt and tell me what it holds";
const THIRD_PROMPT: &str = "and what did that file say about the harness?";
const FOURTH_PROMPT: &str = "summarise everything you have read so far";

/// What `notes.txt` holds.
const NOTES_CONTENT: &str = "the harness reads the file, then replies about it\n";

#[test]
fn later_requests_window_the_oldest_turn_while_the_session_log_keeps_every_line() {
    let workspace = TempWorkspace::new("windowing");
    std::fs::write(workspace.path().join(NOTES), NOTES_CONTENT).expect("failed to seed the workspace");

    let mut server = MockServer::start(
        vec![
            // Turn one: a plain reply.
            Reply { text: Some("the preamble is recorded"), tool_call: None },
            // Turn two: a tool round, then the reply that follows its result.
            Reply { text: None, tool_call: Some(("read", r#"{"path":"notes.txt"}"#)) },
            Reply { text: Some("notes.txt says the harness reads the file"), tool_call: None },
            // Turns three and four: plain replies.
            Reply { text: Some("it says nothing about the harness"), tool_call: None },
            Reply { text: Some("two files read"), tool_call: None },
        ],
        false,
    );

    let (events, status, stdout) = run_turns_with_env(
        workspace.path(),
        &server.base_url,
        &[FIRST_PROMPT, SECOND_PROMPT, THIRD_PROMPT, FOURTH_PROMPT],
        &[("AGENT_CONTEXT_BUDGET", BUDGET.to_string())],
    );

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    for turn_id in 1..=4 {
        assert!(
            events.iter().any(|event| matches!(event, Event::TurnCompleted { turn_id: id } if *id == turn_id)),
            "turn {turn_id} should have completed, got events {events:?}"
        );
    }

    // One request per streamed completion: turns one, two (tool round and its reply), three, four.
    let requests: Vec<serde_json::Value> = (0..5).map(|_| request_from(&mut server)).collect();
    server.stop();

    // (a) The turn-3 request is windowed: the first turn is gone, its tool turn is not.
    let messages = messages_of(&requests[3], "the turn-3 request");
    assert_eq!(messages[0]["role"], "system", "the system prompt leads the window: {messages:?}");
    assert!(
        messages[0]["content"].as_str().is_some_and(|prompt| prompt.contains("coding agent")),
        "the leading message should be the system prompt: {:?}",
        messages[0]
    );
    assert!(
        !messages.iter().any(|message| message["content"] == serde_json::json!(FIRST_PROMPT)),
        "the oldest turn should be outside the window: {:?}",
        user_prompts(&messages),
    );
    assert_eq!(
        messages.last().unwrap()["content"],
        serde_json::json!(THIRD_PROMPT),
        "the current prompt closes the window: {messages:?}"
    );
    assert!(
        serialized_len(&messages) <= BUDGET,
        "the windowed messages should fit {BUDGET} bytes, got {}",
        serialized_len(&messages)
    );
    assert_paired_tool_calls(&messages, "the turn-3 request");

    // A later request stays inside the budget the same way, with a newer current prompt.
    let later = messages_of(&requests[4], "the turn-4 request");
    assert!(
        !later.iter().any(|message| message["content"] == serde_json::json!(FIRST_PROMPT)),
        "the oldest turn should stay outside later windows too: {:?}",
        user_prompts(&later)
    );
    assert_eq!(later.last().unwrap()["content"], serde_json::json!(FOURTH_PROMPT));
    assert!(serialized_len(&later) <= BUDGET, "the later window should fit {BUDGET} bytes");
    assert_paired_tool_calls(&later, "the turn-4 request");

    // (b) The window trimmed requests only: every line the launch emitted is still recorded.
    let recorded = recorded_lines(workspace.path());
    let emitted: Vec<&str> = stdout.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(!emitted.is_empty(), "the launch should have emitted events, got stdout {stdout:?}");
    for line in &emitted {
        assert!(
            recorded.iter().any(|recorded| recorded == line),
            "the session log is missing the emitted line {line:?}, recorded {recorded:?}"
        );
    }
    assert_eq!(
        recorded.len(),
        emitted.len(),
        "every emitted line should be recorded once, got {} recorded lines for {} emitted",
        recorded.len(),
        emitted.len()
    );

    // The dropped turn is still in the log, which is what a relaunch replays.
    assert!(
        emitted.iter().any(|line| line.contains(&serde_json::json!(FIRST_PROMPT).to_string())),
        "the first turn should still be recorded in the session log, got {emitted:?}"
    );
}

/// The `messages` array one request body carries.
fn messages_of(request: &serde_json::Value, which: &str) -> Vec<serde_json::Value> {
    request["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("{which} should carry messages, got {request}"))
        .clone()
}

/// The user prompts in `messages`, in order.
fn user_prompts(messages: &[serde_json::Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The compact JSON length of one serialized array, the size the window is measured against.
fn serialized_len(messages: &[serde_json::Value]) -> usize {
    serde_json::to_string(messages).unwrap_or_default().len()
}

/// Every assistant `tool_calls` message in `messages` has each of its calls answered by a
/// following `tool` message, so the window never left a result orphaned.
fn assert_paired_tool_calls(messages: &[serde_json::Value], which: &str) {
    let mut pending: Vec<String> = Vec::new();
    let mut answered = 0;

    for message in messages {
        match message["role"].as_str() {
            Some("assistant") => {
                if let Some(calls) = message["tool_calls"].as_array() {
                    assert!(!calls.is_empty(), "{which} carries an empty tool_calls array: {message}");
                    for call in calls {
                        let id = call["id"].as_str().unwrap_or_default().to_string();
                        assert!(!id.is_empty(), "{which} carries an unnamed call: {message}");
                        pending.push(id);
                    }
                }
            }
            Some("tool") => {
                let id = message["tool_call_id"].as_str().unwrap_or_default().to_string();
                match pending.iter().position(|seen| *seen == id) {
                    Some(at) => { pending.remove(at); answered += 1; }
                    None => panic!("{which} carries a tool result whose call was windowed away: {id}"),
                }
            }
            _ => {}
        }
    }

    assert!(answered > 0, "{which} should carry at least one paired tool call and result: {messages:?}");
    assert!(pending.is_empty(), "{which} left a tool call without its result: {pending:?}");
}

/// The NDJSON lines the launch recorded in the most recent session directory.
fn recorded_lines(workspace: &Path) -> Vec<String> {
    let sessions: PathBuf = workspace.join(".pi").join("sessions");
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
