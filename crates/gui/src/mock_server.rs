//! A local, scripted OpenAI-compatible chat-completions server.
//!
//! It exists so the GUI can be exercised without a real model: the same role the
//! mock SSE server plays in `crates/agent-core/tests/event_order.rs`. Every
//! completion is streamed as SSE; replies alternate between one `read` tool call
//! and one assistant message, so a turn produces a tool row and streamed text.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use serde_json::{json, Value};

/// A mock server bound to an ephemeral port on localhost.
#[derive(Debug)]
pub struct MockServer {
    base_url: String,
}

impl MockServer {
    /// Bind an ephemeral port and start serving scripted replies in the background.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind mock server");
        let base_url = format!("http://{}", listener.local_addr().expect("mock server address"));

        thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let mut stream = match stream {
                    Ok(stream) => stream,
                    Err(_) => return,
                };

                if let Err(err) = serve(&mut stream, reply(index)) {
                    eprintln!("mock server: failed to serve a completion: {err}");
                    return;
                }
            }
        });

        MockServer { base_url }
    }

    /// The base URL to point `AGENT_BASE_URL` at.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

/// One scripted reply: a tool call on even requests, assistant text on odd ones.
fn reply(index: usize) -> String {
    let mut payload = String::new();

    if index.is_multiple_of(2) {
        let first = json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "call_read_1", "type": "function",
                "function": { "name": "read", "arguments": "" } }] } }],
        });
        let rest = json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": {
                "arguments": r#"{"path":"Cargo.toml"}"# } }] }, "finish_reason": "tool_calls" }],
        });
        payload.push_str(&chunk(&first));
        payload.push_str(&chunk(&rest));
    } else {
        let text = json!({ "choices": [{ "delta": { "content": "read Cargo.toml" }, "finish_reason": "stop" }] });
        payload.push_str(&chunk(&text));
    }

    payload.push_str("data: [DONE]\n\n");
    payload
}

fn chunk(value: &Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(value).expect("chunk serialization"))
}

/// Drain one chat-completions request and answer it with the streamed payload.
fn serve(stream: &mut TcpStream, payload: String) -> std::io::Result<()> {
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
