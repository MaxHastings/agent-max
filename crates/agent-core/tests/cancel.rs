//! Integration test: a `cancel` request arriving while the endpoint is still
//! streaming abandons the turn. The agent drops the response socket, emits
//! `turn_cancelled` instead of `turn_failed`, and — because stdin is served by
//! its own reader thread — still runs the next prompt cleanly.

mod support;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use protocol::Event;

use support::{read_request, TempWorkspace};

/// Pause between the first prompt and the cancel, and again between the cancel
/// and the next prompt. The mock server stalls mid-stream, so any settle time is
/// enough: the agent is blocked on the socket by then.
const SETTLE: Duration = Duration::from_millis(400);

/// The assistant text the stalling endpoint sends before it goes quiet.
const STALLED_TEXT: &str = "still thinking";

/// The assistant text the endpoint sends for the turn after the cancel.
const ANSWERED_TEXT: &str = "answered after the cancel";

#[test]
fn cancel_mid_stream_emits_turn_cancelled_and_the_next_turn_still_runs() {
    let workspace = TempWorkspace::new("cancel");
    let base_url = start_mock_server();

    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-core"))
        .current_dir(workspace.path())
        .env("AGENT_BASE_URL", &base_url)
        .env("AGENT_MODEL", "mock-model")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn agent-core binary");

    let mut stdin = child.stdin.take().expect("stdin should be piped");
    write_request(&mut stdin, r#"{"type":"start_turn","prompt":"slow one"}"#);

    // The endpoint has streamed one slice and then stalled.
    thread::sleep(SETTLE);
    write_request(&mut stdin, "{\"type\":\"cancel\",\"turn_id\":1}");

    // The stalled reader notices the flag and answers `turn_cancelled`.
    thread::sleep(SETTLE);
    write_request(&mut stdin, r#"{"type":"start_turn","prompt":"next one"}"#);
    write_request(&mut stdin, r#"{"type":"shutdown"}"#);
    stdin.flush().expect("failed to flush stdin");
    drop(stdin);

    let output = child.wait_with_output().expect("failed to wait on agent-core");
    let stdout = String::from_utf8(output.stdout).expect("stdout should be valid UTF-8");
    let events = stdout
        .lines()
        .map(|line| serde_json::from_str::<Event>(line).unwrap_or_else(|err| panic!("bad event line {line:?}: {err}")))
        .collect::<Vec<Event>>();

    assert_eq!(output.status.code(), Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");

    // Partial streaming happened, then the cancel — and not a failure — ends turn 1.
    assert_eq!(
        events,
        [
            Event::TurnStarted { turn_id: 1, prompt: "slow one".to_string() },
            Event::AssistantDelta { turn_id: 1, text: STALLED_TEXT.to_string() },
            Event::TurnCancelled { turn_id: 1 },
            Event::TurnStarted { turn_id: 2, prompt: "next one".to_string() },
            Event::AssistantDelta { turn_id: 2, text: ANSWERED_TEXT.to_string() },
            Event::TurnCompleted { turn_id: 2 },
        ],
        "unexpected event sequence, got stdout {stdout:?}"
    );

    // The cancellation is one stdout line of its own, ahead of the next turn.
    let cancelled_at = line_index(&stdout, r#"{"type":"turn_cancelled","turn_id":1}"#);
    let next_started_at = line_index(&stdout, r#"{"type":"turn_started","turn_id":2,"prompt":"next one"}"#);
    assert!(
        cancelled_at < next_started_at,
        "turn_cancelled should come before the next turn_started, got stdout {stdout:?}"
    );
    assert!(
        !stdout.contains("\"type\":\"turn_failed\""),
        "a cancellation is not a failure, got stdout {stdout:?}"
    );
}

/// Write one NDJSON request line and flush it.
fn write_request(stdin: &mut impl Write, line: &str) {
    writeln!(stdin, "{line}").expect("failed to write request");
    stdin.flush().expect("failed to flush stdin");
}

/// Index of the first stdout line equal to `line`.
fn line_index(stdout: &str, line: &str) -> usize {
    stdout
        .lines()
        .position(|candidate| candidate == line)
        .unwrap_or_else(|| panic!("expected the stdout line {line:?}, got {stdout:?}"))
}

/// Start a mock server whose first completion streams one slice and then stalls
/// mid-stream; later completions answer normally.
fn start_mock_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind mock server");
    let base_url = format!("http://{}", listener.local_addr().expect("mock server address"));

    thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(_) => return,
            };

            // The first completion stalls; every later one answers normally.
            let served = match index {
                0 => stall_mid_stream(&mut stream),
                _ => stream_completion(&mut stream, ANSWERED_TEXT),
            };
            if let Err(err) = served {
                eprintln!("mock server: failed to serve a completion: {err}");
                return;
            }
        }
    });

    base_url
}

/// Answer the first request with one streamed slice, then hold the connection
/// open: the stalled agent is the one that has to notice the cancellation, so
/// this only returns once the client drops the socket.
fn stall_mid_stream(stream: &mut TcpStream) -> std::io::Result<()> {
    read_request(stream)?;

    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")?;
    stream.write_all(chunk_bytes(&chunk(&delta(STALLED_TEXT, false))).as_bytes())?;
    stream.flush()?;

    // Nothing more arrives until the client closes: that is the cancellation.
    let mut sink = [0u8; 64];
    let _ = stream.read(&mut sink)?;
    Ok(())
}

/// Answer a request with one complete streamed completion.
fn stream_completion(stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
    read_request(stream)?;

    let mut payload = chunk(&delta(text, true));
    payload.push_str("data: [DONE]\n\n");

    stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        )
        .as_bytes(),
    )?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

/// One `choices[0].delta.content` chunk, optionally the final one.
fn delta(text: &str, finished: bool) -> serde_json::Value {
    serde_json::json!({
        "choices": [{
            "delta": { "content": text },
            "finish_reason": if finished { serde_json::json!("stop") } else { serde_json::Value::Null },
        }],
    })
}

fn chunk(value: &serde_json::Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(value).expect("chunk serialization"))
}

/// One chunked-transfer chunk: the hex size, the payload, and the CRLF after it.
fn chunk_bytes(payload: &str) -> String {
    format!("{:x}\r\n{}\r\n", payload.len(), payload)
}
