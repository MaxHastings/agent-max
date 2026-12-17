//! End-to-end check of the Maintain flow without opening a window: the maintain-framed
//! turn asks the agent to review the workspace and surface its fixes as a task
//! proposal, the GUI side accepts it (what the window's Accept button does), and the
//! accepted turn runs in a fresh context, edits the planted defect, and reports the
//! file it changed — the review → proposal → accept → changed-files flow the
//! Maintain button drives.

use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, maintain, mock_server, transcript};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The workspace file with the planted defect, and its corrected contents.
const DEFECT_PATH: &str = "total.py";
const FIXED_CONTENT: &str = "def total(values):\n    # fixed: include the last value\n    return sum(values)\n";

const TITLE: &str = "Fix the off-by-one in total";
const DESCRIPTION: &str = "Rewrite total.py so sum() covers every value";
const PROPOSE_INPUT: &str = r#"{"title":"Fix the off-by-one in total","description":"Rewrite total.py so sum() covers every value"}"#;
const FIX_INPUT: &str = r#"{"path":"total.py","content":"def total(values):\n    # fixed: include the last value\n    return sum(values)\n"}"#;

#[test]
fn a_maintain_turn_surfaces_a_fix_and_accepting_it_reports_the_changed_file() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    // A workspace holding the defect the review is supposed to find.
    let workspace = std::env::temp_dir().join(format!(
        "gui-maintain-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&workspace).expect("failed to create temp workspace");
    std::fs::write(workspace.join(DEFECT_PATH), "def total(values):\n    return sum(values[:-1])\n")
        .expect("failed to plant the defect");

    std::env::set_current_dir(&workspace).expect("failed to enter the temp workspace");

    // The GUI passes its own environment to the agent; point it at the mock.
    // Replies serve one chat-completions request each, in order:
    //   turn 1 (the review) proposes the fix, then closes;
    //   the accepted turn 2 applies it, then closes.
    let server = mock_server::MockServer::start_scripted(vec![
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_propose_1", "propose_task", PROPOSE_INPUT)) },
        mock_server::ScriptedReply { text: Some("one fix proposed"), tool_call: None },
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_fix_1", "write", FIX_INPUT)) },
        mock_server::ScriptedReply { text: Some("applied the fix"), tool_call: None },
    ]);
    std::env::set_var("AGENT_BASE_URL", server.base_url());
    std::env::set_var("AGENT_MODEL", "mock-model");

    let (updates, received) = mpsc::channel();
    let agent = agent::start(&binary, updates).expect("failed to start agent-core");

    // The Maintain button's turn: the maintain-framed prompt, nothing typed.
    agent.start_turn(&maintain::prompt());

    let mut transcript = transcript::Transcript::default();
    let mut saw_proposal = false;
    let mut review_done = false;
    let mut accepted_turn_done = false;

    while !accepted_turn_done {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::TurnStarted { turn_id: 1, prompt })) => {
                assert_eq!(prompt, maintain::prompt(), "the Maintain turn carries the maintain framing");
                transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: prompt.clone() });
            }
            // The review found a fix: the window shows it as Accept/Decline.
            Ok(agent::Update::Event(Event::Proposal { turn_id, title, description })) => {
                assert_eq!(turn_id, 1, "the fix belongs to the review turn");
                assert_eq!(title, TITLE);
                assert_eq!(description, DESCRIPTION);
                transcript.apply(&Event::Proposal { turn_id, title: title.clone(), description: description.clone() });
                saw_proposal = true;
            }
            // The accepted fix's write waits for the operator's answer.
            Ok(agent::Update::Event(Event::ApprovalRequest { call_id, name, .. })) => {
                assert_eq!(name, "write", "only the accepted fix needs an answer");
                agent.answer_approval(&call_id, true);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 1 })) => {
                // The review is over: accept the fix, the way the window's Accept button does.
                assert!(saw_proposal, "the proposal should arrive before the review completes");
                review_done = true;
                agent.start_task(TITLE, DESCRIPTION);
            }
            Ok(agent::Update::Event(Event::FilesChanged { turn_id, files })) => {
                assert!(review_done, "the changed file comes from the accepted turn");
                assert_eq!(turn_id, 2, "the changed file belongs to the accepted turn");
                assert_eq!(files, [DEFECT_PATH]);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 2 })) => accepted_turn_done = true,
            Ok(agent::Update::Event(event)) => transcript.apply(&event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the accepted turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    // The window opens on the provider the launch resolved, then the maintain-framed
    // prompt.
    match &transcript.rows()[0] {
        transcript::Row::Config { base_url, model } => {
            assert_eq!(base_url, &server.base_url(), "the row should name the endpoint the turns use");
            assert_eq!(model, "mock-model", "the row should name the model the turns use");
        }
        other => panic!("expected the provider row first, got {other:?}"),
    }
    assert_eq!(transcript.rows()[1], transcript::Row::Prompt(maintain::prompt()));

    // The accepted fix did real filesystem work: the defect is gone.
    let applied = std::fs::read_to_string(workspace.join(DEFECT_PATH)).expect("total.py should exist");
    assert_eq!(applied, FIXED_CONTENT);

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
