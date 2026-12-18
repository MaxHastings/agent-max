//! End-to-end check of the task-proposal loop without opening a window: the
//! model proposes a task, the GUI side accepts it, the accepted turn runs in a
//! fresh context and writes a file, and the turn reports the changed file —
//! the same propose → accept → write → changed-files flow the window drives.

use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, mock_server, transcript};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(1);

const TITLE: &str = "Add changelog";
const DESCRIPTION: &str = "Write a CHANGELOG.md entry for the release";
const PROPOSE_INPUT: &str = r#"{"title":"Add changelog","description":"Write a CHANGELOG.md entry for the release"}"#;
const WRITE_INPUT: &str = r#"{"path":"notes.txt","content":"hello from agent"}"#;

#[test]
fn a_proposed_task_runs_on_accept_and_reports_its_changed_files() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    // Run the agent in a temp workspace so its writes and session log stay there.
    let workspace = std::env::temp_dir().join(format!(
        "gui-proposal-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&workspace).expect("failed to create temp workspace");
    std::env::set_current_dir(&workspace).expect("failed to enter the temp workspace");

    // The GUI passes its own environment to the agent; point it at the mock.
    // Replies serve one chat-completions request each, in order:
    //   turn 1 proposes the task, then closes;
    //   the accepted turn 2 writes a file, then closes.
    let server = mock_server::MockServer::start_scripted(vec![
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_propose_1", "propose_task", PROPOSE_INPUT)) },
        mock_server::ScriptedReply { text: Some("proposed the task"), tool_call: None },
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_write_1", "write", WRITE_INPUT)) },
        mock_server::ScriptedReply { text: Some("done"), tool_call: None },
    ]);
    std::env::set_var("AGENT_BASE_URL", server.base_url());
    std::env::set_var("AGENT_MODEL", "mock-model");

    let (updates, received) = mpsc::channel();
    let agent = agent::start(&binary, updates).expect("failed to start agent-core");
    agent.start_turn("propose a task for me");

    let mut transcript = transcript::Transcript::default();
    let mut saw_proposal = false;
    let mut accepted_turn_done = false;

    while !accepted_turn_done {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::PlanningResult {turn_id,result:protocol::planning::Result::Work{title,description}})) => {
                assert_eq!(turn_id, 1, "the proposal belongs to the first turn");
                assert_eq!(title, TITLE);
                assert_eq!(description, DESCRIPTION);
                transcript.apply(&Event::PlanningResult{turn_id,result:protocol::planning::Result::Work{title:title.clone(),description:description.clone()}});
                saw_proposal = true;
            }
            // The accepted turn's write waits for the operator's answer.
            Ok(agent::Update::Event(Event::ApprovalRequest { call_id, name, .. })) => {
                assert_eq!(name, "write", "only the accepted turn's write needs an answer");
                agent.answer_approval(&call_id, true);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 1 })) => {
                // The proposing turn is over: accept the task, the way the
                // window's Accept button does.
                assert!(saw_proposal, "the proposal should arrive before the turn completes");
                agent.start_task(TITLE, DESCRIPTION);
            }
            Ok(agent::Update::Event(Event::FilesChanged { turn_id, files })) => {
                assert_eq!(turn_id, 2, "the changed files belong to the accepted turn");
                assert_eq!(files, ["notes.txt"]);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 2 })) => accepted_turn_done = true,
            Ok(agent::Update::Event(event)) => transcript.apply(&event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the accepted turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    // The proposal shows as its own transcript row.
    assert!(
        transcript.rows().iter().any(|row| matches!(
            row,
            transcript::Row::Planning{result:protocol::planning::Result::Work{title,description},..} if title == TITLE && description == DESCRIPTION
        )),
        "unexpected transcript rows: {:?}", transcript.rows()
    );

    // The accepted turn's write did real filesystem work in the temp workspace.
    let written = std::fs::read_to_string(workspace.join("notes.txt")).expect("notes.txt should exist");
    assert_eq!(written, "hello from agent");

    // Closing the window means shutdown, and the child must exit cleanly.
    agent.shutdown();
    match received.recv_timeout(TIMEOUT) {
        Ok(agent::Update::Exited(status)) => {
            assert!(status.success(), "agent-core should exit cleanly, got {status}");
        }
        Ok(other) => panic!("expected the agent to exit after shutdown, got {other:?}"),
        Err(err) => panic!("agent did not exit after shutdown: {err}"),
    }
}
