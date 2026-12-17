//! A local, scripted OpenAI-compatible chat-completions server.
//!
//! It exists so the GUI can be exercised without a real model: the same role the
//! mock SSE server plays in `crates/agent-core/tests/event_order.rs`. Every
//! completion is streamed as SSE; replies alternate between one tool call and one
//! assistant message, and the tool alternates between `read` and `write`, so a run of
//! turns exercises both the ungated read and the approval-gated write.
//! The chunks are paced with a short pause between them, so a turn stays open
//! long enough to be cancelled mid-stream.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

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

    /// Bind an ephemeral port and serve `replies` as its streamed completions,
    /// cycling through the list forever: one reply per chat-completions request,
    /// in order. Tests use the first few; the mock-server example loops it.
    pub fn start_scripted(replies: Vec<ScriptedReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind mock server");
        let base_url = format!("http://{}", listener.local_addr().expect("mock server address"));

        thread::spawn(move || {
            for reply in replies.iter().cycle() {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(_) => return,
                };

                if let Err(err) = serve(&mut stream, chunks_from(reply)) {
                    eprintln!("mock server: failed to serve a completion: {err}");
                    return;
                }
            }
        });

        MockServer { base_url }
    }
}

/// One scripted completion for [`MockServer::start_scripted`]: assistant text
/// and/or a single tool call the model asks for, each served as one reply.
pub struct ScriptedReply {
    /// Assistant text, streamed as one delta when present.
    pub text: Option<&'static str>,
    /// One tool call as (call id, tool name, raw arguments), streamed when present.
    pub tool_call: Option<(&'static str, &'static str, &'static str)>,
}

/// The SSE chunks of one scripted reply: the tool call first, then any text,
/// closed by `[DONE]`.
fn chunks_from(reply: &ScriptedReply) -> Vec<String> {
    let mut chunks = Vec::new();

    if let Some((call_id, name, arguments)) = reply.tool_call {
        let first = json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": call_id, "type": "function",
                "function": { "name": name, "arguments": "" } }] } }],
        });
        let rest = json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": {
                "arguments": arguments } }] }, "finish_reason": "tool_calls" }],
        });
        chunks.push(chunk(&first));
        chunks.push(chunk(&rest));
    }

    if let Some(text) = reply.text {
        let delta = json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] });
        chunks.push(chunk(&delta));
    }

    chunks.push("data: [DONE]\n\n".to_string());
    chunks
}
/// The pause between two streamed chunks: it keeps a turn open long enough
/// that a `Cancel` request can catch it mid-stream.
const CHUNK_DELAY: Duration = Duration::from_millis(400);

/// One scripted reply as its SSE chunks: a tool call on even requests, assistant
/// text on odd ones. `pair` counts them: the first pair and every other pair asks
/// for a `read`, the pairs between them ask for a `write`.
fn reply(index: usize) -> Vec<String> {
    let pair = index / 2;
    let mut chunks = Vec::new();

    if index.is_multiple_of(2) {
        chunks.extend(tool_call(pair));
    } else {
        let text = json!({ "choices": [{ "delta": { "content": closing_text(pair), "finish_reason": "stop" } }] });
        chunks.push(chunk(&text));
    }

    chunks.push("data: [DONE]\n\n".to_string());
    chunks
}

/// The tool call one pair asks for: `read` on the first and every other pair, and a
/// `write` on the pairs between them, so the approval gate gets exercised too.
fn tool_call(pair: usize) -> Vec<String> {
    let (call_id, name, arguments) = if pair.is_multiple_of(2) {
        ("call_read_1", "read", r#"{"path":"Cargo.toml"}"#)
    } else {
        ("call_write_1", "write", r#"{"path":"notes.txt","content":"hello from agent"}"#)
    };

    let first = json!({
        "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": call_id, "type": "function",
            "function": { "name": name, "arguments": "" } }] } }],
    });
    let rest = json!({
        "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": {
            "arguments": arguments } }] }, "finish_reason": "tool_calls" }],
    });

    vec![chunk(&first), chunk(&rest)]
}

/// The assistant message that closes one pair's turn.
fn closing_text(pair: usize) -> &'static str {
    if pair.is_multiple_of(2) {
        "read Cargo.toml"
    } else {
        "wrote notes.txt"
    }
}

/// The assistant text that answers every turn of [`markdown_script`]: a heading, bold
/// text, and a fenced code block, so the window's markdown rendering can be seen styled
/// rather than as literal `#`, `**`, and backticks.
pub const MARKDOWN_REPLY: &str = concat!(
    "# Turn complete\n\n",
    "This turn **read the manifest** and wrote a note.\n\n",
    "```rust\nfn main() {\n    println!(\"done\");\n}\n```\n",
);

/// The scripted replies for a markdown check: every turn answers with [`MARKDOWN_REPLY`],
/// so a prompt typed in the window comes back as styled markdown.
pub fn markdown_script() -> Vec<ScriptedReply> {
    vec![ScriptedReply { text: Some(MARKDOWN_REPLY), tool_call: None }]
}

fn chunk(value: &Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(value).expect("chunk serialization"))
}

/// Drain one chat-completions request and answer it with the streamed chunks.
fn serve(stream: &mut TcpStream, chunks: Vec<String>) -> std::io::Result<()> {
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

    let payload_len: usize = chunks.iter().map(|chunk| chunk.len()).sum();
    stream.write_all(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
            payload_len
        )
        .as_bytes(),
    )?;

    // Pace the chunks so a turn stays open long enough to be cancelled
    // mid-stream, the way a real endpoint streams.
    for (index, chunk) in chunks.iter().enumerate() {
        if index > 0 {
            thread::sleep(CHUNK_DELAY);
        }
        stream.write_all(chunk.as_bytes())?;
        stream.flush()?;
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}
