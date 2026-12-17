//! Integration test: a `Cancel` that crosses with a pending destructive-tool approval
//! abandons the turn. The approval answer still arrives — approved — so the only thing
//! between the tool and the workspace is the cancellation: the turn loop must re-check
//! the flag before it executes the call, not only before it asks about it. No tool
//! result is emitted, and the turn is reported as `turn_cancelled` instead.
//!
//! The requests are written one at a time against stdout, so the cancellation is
//! guaranteed to land while the approval question is already out and the answer is
//! still being awaited: streaming is over by then, so the flag cannot be catching the
//! turn mid-response.

mod support;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use protocol::{Event, Request};

use support::{MockServer, Reply, TempWorkspace, ENV_MODEL};

/// The call id the mock server gives every tool call it scripts.
const CALL_ID: &str = "call_write_1";

/// The file the scripted write asks for, relative to the temp workspace.
const NOTE: &str = "notes.txt";

/// The arguments the scripted write carries.
const WRITE_INPUT: &str = r#"{"path":"notes.txt","content":"hello from agent"}"#;


/// The turn this launch runs; the first turn of a fresh launch is always turn 1.
const TURN_ID: u64 = 1;

/// How many stdout lines are read before the approval question must have shown up. A
/// launch that has not asked by then is broken, not merely slow.
const MAX_LINES_BEFORE_APPROVAL: usize = 32;

#[test]
fn a_cancel_during_the_approval_never_runs_the_tool() {
    let workspace = TempWorkspace::new("cancel-during-approval");
    // One scripted completion only: the turn is abandoned before it can ask for a
    // second one, so the mock server is left with nothing to serve.
    let mut server = MockServer::start(vec![Reply { text: None, tool_call: Some(("write", WRITE_INPUT)) }], false);

    let mut agent = launch(workspace.path(), &server.base_url);

    // The turn goes out on its own.
    send(&mut agent, &Request::StartTurn { prompt: "write a note".to_string() });

    // The model asks for the write, and the agent asks the operator about it.
    let asked = read_until_approval_request(&mut agent);
    assert!(
        asked.iter().any(|event| matches!(event, Event::ApprovalRequest { call_id, name, .. }
            if call_id == CALL_ID && name == "write")),
        "the launch should ask about the write before the cancel lands, got {asked:?}"
    );

    // The cancellation crosses with the question still unanswered, then the answer
    // arrives approved — the turn has no approval to fall back on.
    send(&mut agent, &Request::Cancel { turn_id: TURN_ID });
    send(&mut agent, &Request::ApprovalResponse { call_id: CALL_ID.to_string(), approved: true });

    let events = finish(agent);

    // Nothing ran: no tool result of any kind reached the model.
    assert!(
        !events.iter().any(|event| matches!(event, Event::ToolResult { .. })),
        "a cancelled turn must emit no tool result, got {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(event, Event::TurnCancelled { turn_id } if *turn_id == TURN_ID)),
        "the abandoned turn should be reported as cancelled, got {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(event, Event::TurnCompleted { .. })),
        "an abandoned turn does not complete, got {events:?}"
    );
    assert!(
        !workspace.path().join(NOTE).exists(),
        "an approved-but-cancelled write must not touch the workspace, got {events:?}"
    );

    server.stop();
}

/// Spawn agent-core in `workspace` with its stdin and stdout in hand, so a test can
/// write one request and read one event at a time.
fn launch(workspace: &Path, base_url: &str) -> Agent {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-core"))
        .current_dir(workspace)
        .env("AGENT_BASE_URL", base_url)
        .env("AGENT_MODEL", ENV_MODEL)
        .env("AGENT_API_KEY", "test-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn agent-core binary");

    Agent {
        stdin: child.stdin.take().expect("stdin should be piped"),
        stdout: BufReader::new(child.stdout.take().expect("stdout should be piped")),
        child,
    }
}

/// Write one request to the agent's stdin and flush it, so it lands before the next read.
fn send(agent: &mut Agent, request: &Request) {
    let line = serde_json::to_string(request).expect("request serialization");
    writeln!(agent.stdin, "{line}").expect("failed to write a stdin line");
    agent.stdin.flush().expect("failed to flush stdin");
}

/// Read events until the approval question arrives, and hand back everything read so
/// far. Panics when the launch ends, or asks nothing within [`MAX_LINES_BEFORE_APPROVAL`]
/// lines, so a broken launch fails here instead of hanging the suite.
fn read_until_approval_request(agent: &mut Agent) -> Vec<Event> {
    let mut events = Vec::new();

    for _ in 0..MAX_LINES_BEFORE_APPROVAL {
        match read_event(&mut agent.stdout) {
            Some(event) => {
                let asked = matches!(event, Event::ApprovalRequest { .. });
                events.push(event);
                if asked {
                    return events;
                }
            }
            None => {
                agent.child.wait().ok();
                panic!("agent-core stopped before asking about the write, got {events:?}");
            }
        }
    }

    agent.child.kill().ok();
    panic!("agent-core never asked about the write, got {events:?}");
}

/// Close the agent's stdin, read the events it still owes, wait for it to exit, and
/// hand back everything emitted after the approval question.
fn finish(agent: Agent) -> Vec<Event> {
    // Closing stdin is what ends the launch: the request reader thread finishes, and the
    // receive loop the turn ran in leaves.
    let Agent { stdin, mut stdout, mut child } = agent;
    drop(stdin);

    let mut events = Vec::new();
    while let Some(event) = read_event(&mut stdout) {
        events.push(event);
    }

    let status = child.wait().expect("agent-core should exit once stdin closes");
    assert_eq!(status.code(), Some(0), "agent-core should exit cleanly, got {status:?}");

    events
}

/// One launched agent process: the child plus its two pipes.
struct Agent {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    child: Child,
}

/// The next event on stdout, or `None` once the agent closed it. Blank lines are
/// skipped, since every line the agent writes is an event.
fn read_event(stdout: &mut BufReader<ChildStdout>) -> Option<Event> {
    loop {
        let mut line = String::new();
        match stdout.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(err) => panic!("failed to read agent-core stdout: {err}"),
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        return Some(
            serde_json::from_str::<Event>(trimmed)
                .unwrap_or_else(|err| panic!("bad event line {trimmed:?}: {err}")),
        );
    }
}
