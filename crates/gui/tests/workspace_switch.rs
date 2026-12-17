//! Taking on another workspace, headless: `agent::start_in` must put the `agent-core` child in
//! the chosen directory, so the session directory it appends to and the tool specs it hands the
//! provider both resolve under that directory rather than under the directory the test — or the
//! launch that picked the workspace — happened to run in.
//!
//! The endpoint under test is a local server that records every request body, because the tool
//! specs the agent reports are only visible there: on the wire to the provider, never on stdout.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gui::agent;
use protocol::Event;
use serde_json::{json, Value};

/// How long to wait for one agent update before giving up: a stalled agent fails this test
/// within a couple of seconds rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(2);

/// The model this launch is handed as `AGENT_MODEL`, so the reported `config` names it.
const MODEL: &str = "mock-model";

/// The file the scripted `read` call asks for, seeded in the temp workspace: reading it back
/// proves the tool resolved inside that workspace.
const MARKER_FILE: &str = "workspace-marker.txt";

/// The marker's contents, which the tool result must carry back.
const MARKER_BODY: &str = "read inside the chosen workspace";

/// How many chat-completions requests the recording server serves before it stops.
const MAX_REQUESTS: usize = 4;

#[test]
fn start_in_puts_the_agent_child_in_the_chosen_workspace() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    let workspace = TempWorkspace::new("workspace-switch");
    // The child's own `current_dir` is the real path, so the comparison is made on that.
    let root = workspace.path().canonicalize().expect("failed to resolve the temp workspace");
    fs::write(root.join(MARKER_FILE), MARKER_BODY).expect("failed to seed the workspace");

    let server = RecordingServer::start();
    std::env::set_var("AGENT_BASE_URL", server.base_url());
    std::env::set_var("AGENT_MODEL", MODEL);

    let (updates, received) = mpsc::channel();
    let agent = agent::start_in(&binary, &root, updates).expect("failed to start the agent in the workspace");
    agent.start_turn("read the workspace marker");

    // The launch reports its provider before any turn, then the turn asks for the marker.
    let mut events: Vec<Event> = Vec::new();
    let mut turn_completed = false;

    while !turn_completed {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(event)) => {
                turn_completed = matches!(event, Event::TurnCompleted { .. });
                events.push(event);
            }
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the turn completed: {status}"),
            Err(err) => panic!("timed out waiting for agent updates: {err}"),
        }
    }

    assert_eq!(
        events.first(),
        Some(&Event::Config { base_url: server.base_url().to_string(), model: MODEL.to_string() }),
        "the launch should report the endpoint and model it resolves, got {events:?}"
    );

    // The scripted read came back with the marker's contents, so the tool ran inside the
    // chosen workspace rather than in the directory the launch was started from.
    assert!(
        events.iter().any(|event| match event {
            Event::ToolResult { name, output, .. } => name == "read" && output.contains(MARKER_BODY),
            _ => false,
        }),
        "the read should have returned the marker from the chosen workspace, got {events:?}"
    );

    // The session the launch appended to sits under the chosen workspace, and its log recorded
    // the turn that just ran. If the child had kept the launch's directory, none of this would
    // be here at all.
    let launched = newest_session(&root).expect("the launch should have minted a session under the chosen workspace");
    let launched_log = root.join(".pi").join("sessions").join(&launched).join("events.ndjson");
    let recorded = read_log(&launched_log);
    assert!(
        recorded.iter().any(|event| matches!(event, Event::TurnStarted { .. })),
        "the session log should record the turn, got {recorded:?}"
    );

    // A fresh session is minted inside that same workspace and named back to the GUI.
    agent.new_session();
    let session_id = loop {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::SessionStarted { session_id })) => break session_id,
            Ok(agent::Update::Event(event)) => events.push(event),
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the session switch: {status}"),
            Err(err) => panic!("timed out waiting for the session switch: {err}"),
        }
    };

    // The fresh directory is under the chosen workspace too, opened with its own boundary.
    let fresh = read_log(&root.join(".pi").join("sessions").join(&session_id).join("events.ndjson"));
    assert_eq!(
        fresh.first(),
        Some(&Event::SessionStarted { session_id: session_id.clone() }),
        "the fresh session should open with its own boundary, got {fresh:?}"
    );

    // The tool specs the agent reports to the provider name the chosen workspace.
    let body = server.body();
    let specs = body["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("the request should carry the tool specs, got {body}"));
    let names: Vec<&str> = specs
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        ["read", "ls", "grep", "find", "edit", "write", "exec", "update_plan", "propose_task"],
        "the agent should report all of its workspace tools, got {names:?}"
    );

    // `read`'s spec is the one that names the workspace, so that path is the chosen directory.
    let read = specs
        .iter()
        .find(|spec| spec["function"]["name"].as_str() == Some("read"))
        .expect("the read spec should be there");
    let description = read["function"]["description"].as_str().expect("the read spec should describe its workspace");
    let named = description
        .split_once("workspace at ")
        .and_then(|(_, tail)| tail.split_once(". "))
        .map(|(path, _)| path.trim())
        .unwrap_or_else(|| panic!("the read spec should name its workspace, got {description:?}"));

    assert_eq!(
        PathBuf::from(named).canonicalize().unwrap_or_else(|err| panic!("{named:?} should resolve: {err}")),
        root,
        "the tool specs should resolve under the chosen workspace, got {named:?}"
    );

    // Closing the window means shutdown, and the child must exit cleanly.
    agent.shutdown();
    match received.recv_timeout(TIMEOUT) {
        Ok(agent::Update::Exited(status)) => assert!(status.success(), "agent-core should exit cleanly, got {status}"),
        Ok(other) => panic!("expected the agent to exit after shutdown, got {other:?}"),
        Err(err) => panic!("agent did not exit after shutdown: {err}"),
    }
}

/// A temp workspace the agent runs against, removed when dropped.
struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "gui-workspace-switch-{label}-{}-{}",
            std::process::id(),
            nanos()
        ));
        fs::create_dir_all(&path).expect("failed to create the temp workspace");
        TempWorkspace(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

/// The newest session directory under the workspace's `.pi/sessions/`: session ids begin with
/// a UTC stamp, so the greatest name is the most recent session.
fn newest_session(root: &Path) -> Option<String> {
    let mut names: Vec<String> = fs::read_dir(root.join(".pi").join("sessions"))
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.reverse();

    names.into_iter().next()
}

/// One session's recorded event lines, parsed. A missing log fails the test: the directory the
/// agent appends to is part of what this test checks.
fn read_log(log: &Path) -> Vec<Event> {
    let contents = fs::read_to_string(log)
        .unwrap_or_else(|err| panic!("the session log {} should exist: {err}", log.display()));

    contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Event>(line).unwrap_or_else(|err| panic!("bad event line {line:?}: {err}")))
        .collect()
}

/// A local chat-completions server that records every request body it serves: the tool specs
/// the agent reports are only observable on the wire to the provider.
struct RecordingServer {
    base_url: String,
    bodies: mpsc::Receiver<String>,
}

impl RecordingServer {
    /// Serve the scripted marker read first and a closing message after it, recording each
    /// request body, and stop after [`MAX_REQUESTS`] requests.
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind the recording server");
        let base_url = format!("http://{}", listener.local_addr().expect("the recording server address"));
        let (sender, bodies) = mpsc::channel();

        thread::spawn(move || {
            for (index, accepted) in listener.incoming().take(MAX_REQUESTS).enumerate() {
                let mut stream = match accepted {
                    Ok(stream) => stream,
                    Err(_) => return,
                };

                let body = match read_body(&mut stream) {
                    Ok(body) => body,
                    Err(_) => return,
                };
                let _ = sender.send(body);

                // The first request is answered with the marker read; every later one with text.
                let chunks = if index.is_multiple_of(2) {
                    tool_call_chunks()
                } else {
                    vec![closing_chunk()]
                };

                if write_reply(&mut stream, &chunks).is_err() {
                    return;
                }
            }
        });

        RecordingServer { base_url, bodies }
    }

    /// The base URL to point `AGENT_BASE_URL` at.
    fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The request body the agent sent, parsed.
    fn body(&self) -> Value {
        let body = self.bodies.recv().expect("expected a chat-completions request");
        serde_json::from_str(&body).unwrap_or_else(|err| panic!("request JSON ({err}): {body}"))
    }
}

/// The chunks one streamed `read` call for the marker file: the call, then its arguments.
fn tool_call_chunks() -> Vec<String> {
    let opened = json!({
        "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "call_read_1", "type": "function",
            "function": { "name": "read", "arguments": "" } }] } }],
    });
    let arguments = json!({
        "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function":
            { "arguments": format!(r#"{{"path":"{MARKER_FILE}"}}"#) } }] }, "finish_reason": "tool_calls" }],
    });

    vec![chunk(&opened), chunk(&arguments)]
}

/// One streamed closing message, closed by `[DONE]`.
fn closing_chunk() -> String {
    let text = json!({ "choices": [{ "delta": { "content": "read the workspace marker", "finish_reason": "stop" } }] });
    chunk(&text)
}

fn chunk(value: &Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(value).expect("chunk serialization"))
}

/// Read one chat-completions request, returning its JSON body.
fn read_body(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut content_length = 0usize;

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Answer one request with its SSE chunks.
fn write_reply(stream: &mut TcpStream, chunks: &[String]) -> std::io::Result<()> {
    // Every streamed completion ends with `[DONE]`, the way a real endpoint closes one.
    let payload = format!("{}data: [DONE]\n\n", chunks.concat());

    stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        )
        .as_bytes(),
    )?;
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
