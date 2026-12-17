//! End-to-end check of the Auto flow without opening a window: the auto-framed turn plans
//! against the direction saved in `.pi/direction.md` and surfaces its step as a task
//! proposal, the window answers that card itself — what `drain_updates` does while the auto
//! flag is set, standing in for the Accept button — and the accepted turn runs in a fresh
//! context with no operator press in between. The planning turn leaves the workspace exactly
//! as the direction left it; the accepted step does the writing.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, auto, mock_server, transcript};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The direction the workspace holds when the operator presses Auto.
const DIRECTION: &str = "Keep the harness minimal: build only what a test needs.";

/// The direction file, relative to the workspace root.
const DIRECTION_FILE: &str = ".pi/direction.md";

/// The file the accepted step builds.
const STEP_PATH: &str = "auto_step.txt";

const TITLE: &str = "Add the fixture the auto loop needs";
const DESCRIPTION: &str = "Write auto_step.txt describing the minimal auto step";
const PROPOSE_INPUT: &str = r#"{"title":"Add the fixture the auto loop needs","description":"Write auto_step.txt describing the minimal auto step"}"#;
const WRITE_INPUT: &str = r#"{"path":"auto_step.txt","content":"auto step built against the direction"}"#;
const STEP_CONTENT: &str = "auto step built against the direction";

#[test]
fn an_auto_turn_is_accepted_and_run_without_an_operator_press() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    // A workspace holding the direction the plan is framed against.
    let workspace = std::env::temp_dir().join(format!(
        "gui-auto-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(workspace.join(".pi")).expect("failed to create temp workspace");
    std::fs::write(workspace.join(DIRECTION_FILE), DIRECTION).expect("failed to save the direction");

    std::env::set_current_dir(&workspace).expect("failed to enter the temp workspace");

    // The GUI passes its own environment to the agent; point it at the mock.
    // Replies serve one chat-completions request each, in order:
    //   turn 1 (the planning turn) proposes the step, then closes;
    //   the accepted turn 2 builds it, then closes.
    let server = mock_server::MockServer::start_scripted(vec![
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_propose_1", "propose_task", PROPOSE_INPUT)) },
        mock_server::ScriptedReply { text: Some("one step proposed"), tool_call: None },
        mock_server::ScriptedReply { text: None, tool_call: Some(("call_step_1", "write", WRITE_INPUT)) },
        mock_server::ScriptedReply { text: Some("built the step"), tool_call: None },
    ]);
    std::env::set_var("AGENT_BASE_URL", server.base_url());
    std::env::set_var("AGENT_MODEL", "mock-model");

    let (updates, received) = mpsc::channel();
    let agent = agent::start(&binary, updates).expect("failed to start agent-core");

    // The Auto button's turn: the auto-framed prompt, nothing typed.
    agent.start_turn(&auto::prompt());

    let mut transcript = transcript::Transcript::default();
    // What the auto path answered on its own: the window standing in for the operator.
    let mut auto_accepted: Vec<String> = Vec::new();
    let mut auto_allowed: Vec<String> = Vec::new();
    let mut accepted_turn_done = false;

    while !accepted_turn_done {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::TurnStarted { turn_id: 1, prompt })) => {
                assert_eq!(prompt, auto::prompt(), "the Auto turn carries the auto framing");
                transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: prompt.clone() });
            }
            // The planning turn proposed a step: the card is recorded, and the auto path
            // answers it here — no press, the way `drain_updates` answers every proposal
            // while the auto flag is set.
            Ok(agent::Update::Event(Event::Proposal { turn_id, title, description })) => {
                assert_eq!(turn_id, 1, "the step belongs to the planning turn");
                assert_eq!(title, TITLE);
                assert_eq!(description, DESCRIPTION);
                transcript.apply(&Event::Proposal { turn_id, title: title.clone(), description: description.clone() });
                assert!(
                    transcript.decide_proposal(turn_id, &title, &description, true),
                    "a pending proposal card should be waiting for the auto path"
                );
                auto_accepted.push(title.clone());
                agent.start_task(&title, &description);
            }
            // The accepted step's write waits on its Allow/Deny card, which the auto path
            // answers the same way: allowed, with no press.
            Ok(agent::Update::Event(Event::ApprovalRequest { turn_id, call_id, name, input })) => {
                assert_eq!(turn_id, 2, "the gated call comes from the accepted turn");
                transcript.apply(&Event::ApprovalRequest { turn_id, call_id: call_id.clone(), name: name.clone(), input });
                assert!(
                    transcript.decide_approval(&call_id, true),
                    "a pending approval card should be waiting for the auto path"
                );
                auto_allowed.push(name);
                agent.answer_approval(&call_id, true);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 1 })) => {
                // The plan is over with the proposal still unpressed by the operator, and
                // nothing written: the auto path is what accepted the step above.
                assert_eq!(auto_accepted, [TITLE.to_string()], "the auto path should have accepted exactly the proposed step");
                assert_eq!(workspace_files(&workspace), Vec::<String>::new(), "the planning turn wrote a workspace file");
                assert_eq!(saved_direction(&workspace).as_deref(), Some(DIRECTION), "the planning turn changed the direction");
            }
            Ok(agent::Update::Event(Event::FilesChanged { turn_id, files })) => {
                assert_eq!(turn_id, 2, "the built file belongs to the accepted turn");
                assert_eq!(files, [STEP_PATH]);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 2 })) => accepted_turn_done = true,
            // A failed or abandoned turn would have cleared the auto flag; reaching one here
            // means the loop broke, so the test fails on it rather than on a timeout.
            Ok(agent::Update::Event(Event::TurnFailed { turn_id, error })) => {
                panic!("turn {turn_id} failed: {error}");
            }
            Ok(agent::Update::Event(Event::TurnCancelled { turn_id })) => {
                panic!("turn {turn_id} was cancelled: the auto loop must not need a press to end");
            }
            Ok(agent::Update::Event(event)) => transcript.apply(&event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the accepted turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    // Every card the agent raised was answered by the auto path, and none is left pending:
    // the run needed no operator press to get from the proposal to the built file.
    assert_eq!(auto_accepted, [TITLE.to_string()]);
    assert_eq!(auto_allowed, ["write".to_string()]);

    let mut cards = 0;
    for row in transcript.rows() {
        match row {
            transcript::Row::Proposal { decision, title, .. } => {
                cards += 1;
                assert_eq!(title, TITLE);
                assert_eq!(*decision, Some(transcript::Decision::Accept), "the auto path should have accepted the proposal card");
            }
            transcript::Row::Approval { decision, .. } => {
                cards += 1;
                assert_eq!(*decision, Some(transcript::Decision::Allow), "the auto path should have allowed the gated call");
            }
            _ => {}
        }
    }
    assert_eq!(cards, auto_accepted.len() + auto_allowed.len(), "every raised card was answered by the auto path");

    // The window opened on the provider the launch resolved, then the direction the turn
    // plans against, then the auto-framed prompt, and the proposal is its own row.
    match &transcript.rows()[0] {
        transcript::Row::Config { base_url, model } => {
            assert_eq!(base_url, &server.base_url(), "the row should name the endpoint the turns use");
            assert_eq!(model, "mock-model", "the row should name the model the turns use");
        }
        other => panic!("expected the provider row first, got {other:?}"),
    }
    assert_eq!(transcript.rows()[1], transcript::Row::Direction(DIRECTION.to_string()));
    assert_eq!(transcript.rows()[2], transcript::Row::Prompt(auto::prompt()));

    // The accepted step did real filesystem work, and the direction it planned against
    // is untouched.
    let built = std::fs::read_to_string(workspace.join(STEP_PATH)).expect("auto_step.txt should exist");
    assert_eq!(built, STEP_CONTENT);
    assert_eq!(saved_direction(&workspace).as_deref(), Some(DIRECTION));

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

/// The workspace's own files, excluding `.pi/` (where the session log lives).
fn workspace_files(workspace: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(workspace)
        .expect("the workspace should be readable")
        .map(|entry| entry.expect("workspace entry").file_name().to_string_lossy().to_string())
        .filter(|name| name != ".pi")
        .collect();
    files.sort();
    files
}

/// The direction persisted under `workspace`, trimmed the way the agent reads it.
fn saved_direction(workspace: &Path) -> Option<String> {
    let contents = std::fs::read_to_string(workspace.join(DIRECTION_FILE))
        .unwrap_or_else(|err| panic!("{} should exist: {err}", workspace.join(DIRECTION_FILE).display()));
    let trimmed = contents.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
