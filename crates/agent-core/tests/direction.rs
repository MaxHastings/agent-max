//! The direction flow end to end: `set_direction` persists `PROJECT_DIRECTION.md` under
//! the workspace and reports the text back as a `direction` event, a relaunch in the
//! same workspace reports that saved direction at launch, and the next turn's
//! chat-completions request carries it in its system prompt.
//!
//! The harness mirrors `tests/fixture_turn.rs`: a temp workspace, agent-core spawned
//! in it, requests fed on stdin, emitted events asserted as typed `protocol` events.
//! The relaunch case reads the request body too, so it uses the request-recording
//! [`MockServer`] (as `tests/history.rs` does) rather than the recorded fixtures —
//! a system prompt is only observable in what the agent sends the provider.

mod support;

use std::path::Path;

use protocol::{Event, Request};

use support::{request_from, run_requests, ENV_MODEL, MockServer, Reply, TempWorkspace};

/// The direction the tests save.
const DIRECTION: &str = "keep the rewrite minimal";

/// The direction file, relative to the workspace root.
const DIRECTION_FILE: &str = "PROJECT_DIRECTION.md";

/// The prompt the relaunched launch turns on.
const PROMPT: &str = "what should I work on?";

/// The reply the mock server streams for each turn.
const REPLY: &str = "done";

/// Saving a direction reports it back and writes `PROJECT_DIRECTION.md` under the
/// workspace, so the row the window shows matches what was persisted.
#[test]
fn saving_a_direction_reports_the_event_and_writes_the_workspace_file() {
    let workspace = TempWorkspace::new("direction-save");
    let mut server = MockServer::start(vec![Reply { text: Some(REPLY), tool_call: None }], false);

    let (events, status, stdout) = run_requests(
        workspace.path(),
        &server.base_url,
        &[
            Request::SetDirection { text: DIRECTION.to_string() },
            Request::StartTurn { prompt: PROMPT.to_string() },
        ],
    );

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events,
        [
            Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() },
            Event::Direction { text: DIRECTION.to_string() },
            Event::TurnStarted { turn_id: 1, prompt: PROMPT.to_string() },
            Event::AssistantDelta { turn_id: 1, text: REPLY.to_string() },
            Event::TurnCompleted { turn_id: 1 },
        ],
        "the saved direction should be reported before the turn, got {events:?}"
    );

    // What the agent reported is what landed on disk in the workspace.
    assert_eq!(saved_direction(workspace.path()).as_deref(), Some(DIRECTION));

    server.stop();
}

/// A relaunch in the same workspace seeds the saved direction into the next turn's
/// system prompt, so the direction survives the launch that saved it.
#[test]
fn a_relaunch_seeds_the_saved_direction_into_the_next_turn_system_prompt() {
    let workspace = TempWorkspace::new("direction-relaunch");
    // One reply serves the relaunched launch's single turn.
    let mut server = MockServer::start(vec![Reply { text: Some(REPLY), tool_call: None }], false);

    // First launch: save the direction, no turn.
    let (saved, status, stdout) = run_requests(
        workspace.path(),
        &server.base_url,
        &[Request::SetDirection { text: DIRECTION.to_string() }],
    );
    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
            saved.first(),
            Some(&Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() }),
            "the saving launch should report its provider settings first, got {saved:?}"
        );
    assert_eq!(
        saved.get(1),
        Some(&Event::Direction { text: DIRECTION.to_string() }),
        "the saved direction should follow the launch's settings report, got {saved:?}"
    );

    // Relaunch in the same workspace: the saved direction is reported at launch...
    let (relaunched, status, stdout) = run_requests(
        workspace.path(),
        &server.base_url,
        &[Request::StartTurn { prompt: PROMPT.to_string() }],
    );
    assert_eq!(status, Some(0), "the relaunched agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        relaunched.first(),
        Some(&Event::Config { base_url: server.base_url.to_string(), model: ENV_MODEL.to_string() }),
        "the relaunch should report its provider settings first, got {relaunched:?}"
    );
    assert_eq!(
        relaunched.get(1),
        Some(&Event::Direction { text: DIRECTION.to_string() }),
        "the relaunch should then report the saved direction, got {relaunched:?}"
    );

    // ...and that same direction is the system prompt the turn sends the provider.
    let request = request_from(&mut server);
    let messages = request["messages"].as_array().expect("the turn request should carry messages");
    assert_eq!(messages.first().expect("the request should carry a system message")["role"], "system");

    let system = messages[0]["content"].as_str().unwrap_or_else(|| panic!("system message should carry text, got {:?}", messages[0]));
    assert!(
        system.contains(DIRECTION),
        "the next turn's system prompt should carry the saved direction, got {system:?}"
    );

    server.stop();
}

/// The direction persisted under `workspace`, trimmed the way the agent reads it.
fn saved_direction(workspace: &Path) -> Option<String> {
    let contents = std::fs::read_to_string(workspace.join(DIRECTION_FILE))
        .unwrap_or_else(|err| panic!("{} should exist: {err}", workspace.join(DIRECTION_FILE).display()));
    let trimmed = contents.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
