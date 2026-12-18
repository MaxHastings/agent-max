//! End-to-end check of the GUI's agent plumbing without opening a window: a streaming turn
//! against the mock SSE server must produce one prompt row, a tool row plus assistant text — no
//! provider row, since the launch's `config` is the status pill — and shutting down must exit the
//! agent child cleanly.

use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, mock_server, transcript};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(1);

#[test]
fn a_streamed_turn_renders_rows_and_shutdown_exits_cleanly() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    // The GUI passes its own environment to the agent; point it at the mock.
    let server = mock_server::MockServer::start();
    std::env::set_var("AGENT_BASE_URL", server.base_url());
    std::env::set_var("AGENT_MODEL", "mock-model");

    let workspace=std::env::temp_dir().join(format!("gui-agent_stream-{}",std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.toml"),"[workspace]\n").unwrap();
    let (updates, received) = mpsc::channel();
    let agent = agent::start_in(&binary,&workspace,updates).expect("failed to start agent-core");
    agent.start_turn("read the manifest");

    let mut transcript = transcript::Transcript::default();
    let mut completed = false;

    while !completed {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::TurnCompleted { .. })) => completed = true,
            Ok(agent::Update::Event(event)) => transcript.apply(&event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    // The launch's `config` report is the status pill, not a row, so the column holds one prompt
    // row, one tool call row, one tool result row, and one assistant row.
    let rows = transcript.rows();
    assert_eq!(rows.len(), 4, "unexpected transcript rows: {rows:?}");

    assert_eq!(rows[0], transcript::Row::Prompt("read the manifest".to_string()));

    match &rows[1] {
        transcript::Row::ToolCall { name, input } => {
            assert_eq!(name, "read");
            assert_eq!(input, r#"{"path":"Cargo.toml"}"#);
        }
        other => panic!("expected a tool_call row, got {other:?}"),
    }

    match &rows[2] {
        transcript::Row::ToolResult { name, output } => {
            assert_eq!(name, "read");
            assert!(!output.is_empty(), "the read tool should return the manifest");
        }
        other => panic!("expected a tool_result row, got {other:?}"),
    }

    assert_eq!(rows[3], transcript::Row::Assistant("read Cargo.toml".to_string()));

    // Closing the window means shutdown, and the child must exit cleanly.
    agent.shutdown();
    match received.recv_timeout(TIMEOUT) {
        Ok(agent::Update::Exited(status)) => {
            assert!(status.success(), "agent-core should exit cleanly, got {status}");
        }
        Ok(other) => panic!("expected the agent to exit after shutdown, got {other:?}"),
        Err(err) => panic!("agent did not exit after shutdown: {err}"),
    }
    let _=std::fs::remove_dir_all(workspace);
}
