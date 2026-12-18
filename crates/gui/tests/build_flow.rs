//! End-to-end check of the Build flow without opening a window: the build-framed turn
//! plans against the direction saved in `PROJECT_DIRECTION.md` and surfaces its step as a
//! task proposal, the GUI side accepts it (what the window's Accept button does), and
//! the accepted turn runs in a fresh context and reports the file it changed — while
//! the planning turn itself leaves the workspace exactly as the direction left it.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, build, mock_server, transcript};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The direction the workspace holds when the operator presses Build.
const DIRECTION: &str = "Keep the harness minimal: build only what a test needs.";

/// The direction file, relative to the workspace root.
const DIRECTION_FILE: &str = "PROJECT_DIRECTION.md";

/// The file the accepted step builds.
const STEP_PATH: &str = "PROJECT_DIRECTION.md";

const TITLE: &str = "Create the roadmap";
const DESCRIPTION: &str = "Write PROJECT_DIRECTION.md describing the minimal next step";
const PROPOSE_INPUT: &str = r#"{"title":"Create the roadmap","description":"Write PROJECT_DIRECTION.md describing the minimal next step"}"#;
const WRITE_INPUT: &str = r####"{"path":"PROJECT_DIRECTION.md","content":"## Milestones\n### Milestone 1 (CURRENT): Bootstrap\nExit criteria: Runs\n### Milestone 2 (UPCOMING): UI\nExit criteria: UI works\n### Milestone 3 (UPCOMING): Ship\nExit criteria: Package verified"}"####;
const STEP_CONTENT: &str = "## Milestones\n### Milestone 1 (CURRENT): Bootstrap\nExit criteria: Runs\n### Milestone 2 (UPCOMING): UI\nExit criteria: UI works\n### Milestone 3 (UPCOMING): Ship\nExit criteria: Package verified";

#[test]
fn a_build_turn_proposes_against_the_saved_direction_and_writes_no_files() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    // A workspace holding the direction the plan is framed against.
    let workspace = std::env::temp_dir().join(format!(
        "gui-build-flow-{}-{}",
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

    // The Build button's turn: the build-framed prompt, nothing typed.
    agent.start_discovery(&build::prompt(None), true);

    let mut transcript = transcript::Transcript::default();
    let mut saw_proposal = false;
    let mut planning_done = false;
    let mut accepted_turn_done = false;

    while !accepted_turn_done {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::TurnStarted { turn_id: 1, prompt })) => {
                assert_eq!(prompt, build::prompt(None), "the Build turn carries the build framing");
                transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: prompt.clone() });
            }
            // The planning turn planned the step: the window shows it as Accept/Decline.
            Ok(agent::Update::Event(Event::PlanningResult {turn_id,result:protocol::planning::Result::Work{title,description}})) => {
                assert_eq!(turn_id, 1, "the step belongs to the planning turn");
                assert_eq!(title, TITLE);
                assert_eq!(description, DESCRIPTION);
                transcript.apply(&Event::PlanningResult{turn_id,result:protocol::planning::Result::Work{title:title.clone(),description:description.clone()}});
                saw_proposal = true;
            }
            // The one question the flow may answer is the accepted turn's write: the
            // planning turn must not change the workspace, so an answer on any other
            // turn fails the test, and that write is allowed to run.
            Ok(agent::Update::Event(Event::ApprovalRequest { turn_id, call_id, name, .. })) => {
                assert_eq!(turn_id, 2, "only the accepted turn may ask to change the workspace, got {name} on turn {turn_id}");
                agent.answer_approval(&call_id, true);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 1 })) => {
                // The plan is over: nothing was written, so accept the step, the way the
                // window's Accept button does.
                assert!(saw_proposal, "the proposal should arrive before the planning turn completes");
                assert_eq!(workspace_files(&workspace), [STEP_PATH], "the planning turn left the existing direction file unchanged");
                assert_eq!(saved_direction(&workspace).as_deref(), Some(DIRECTION), "the planning turn changed the direction");
                planning_done = true;
                agent.start_task(TITLE, DESCRIPTION);
            }
            Ok(agent::Update::Event(Event::FilesChanged { turn_id, files })) => {
                assert!(planning_done, "the built file comes from the accepted turn");
                assert_eq!(turn_id, 2, "the built file belongs to the accepted turn");
                assert_eq!(files, [STEP_PATH]);
            }
            Ok(agent::Update::Event(Event::TurnCompleted { turn_id: 2 })) => accepted_turn_done = true,
            Ok(agent::Update::Event(event)) => transcript.apply(&event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the accepted turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    // The launch's provider went to the status pill, so the column opens on the direction the
    // turn plans against, then the build-framed prompt, and the proposal is its own row.
    assert_eq!(transcript.rows()[0], transcript::Row::Direction(DIRECTION.to_string()));
    assert_eq!(transcript.rows()[1], transcript::Row::Prompt(build::prompt(None)));

    // The accepted step did real filesystem work, and the direction it planned against
    // is untouched.
    let built = std::fs::read_to_string(workspace.join(STEP_PATH)).expect("PROJECT_DIRECTION.md should exist");
    assert_eq!(built, STEP_CONTENT);
    let plan = protocol::milestones::read_from(&workspace).unwrap();
    let current = &plan.active().unwrap().title;
    assert_eq!(current, "Bootstrap");
    for prompt in [build::prompt, gui::maintain::prompt, gui::auto::prompt] {
        let scoped = prompt(Some(current));
        assert!(scoped.contains(current));
        assert!(!scoped.contains("Ship"));
    }
    assert_eq!(saved_direction(&workspace).as_deref(), Some(STEP_CONTENT));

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
