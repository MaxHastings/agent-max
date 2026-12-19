//! Shared integration-test harness: the mock OpenAI-compatible SSE server,
//! the temp workspace, and the agent-core process runner. Not a test binary
//! itself (it lives in a subdirectory), so each `tests/*.rs` file pulls in only
//! what it uses.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use protocol::{Event, Request};

/// One scripted completion: assistant text and/or a tool call the model asks for.
#[derive(Clone)]
pub struct Reply {
    pub text: Option<&'static str>,
    pub tool_call: Option<(&'static str, &'static str)>,
}

/// The `AGENT_MODEL` every harness launch is handed, named by tests that watch which
/// source a setting resolved from.
pub const ENV_MODEL: &str = "mock-model";

/// The wall-clock budget one harness launch may take. A launch that outlives it is killed and
/// the test fails on the elapsed time, so a hung agent fails instead of stalling the whole suite. Git fingerprint
/// and policy checks are exercised on real disk; allow five seconds under concurrent tests.
pub const RUN_BUDGET: Duration = Duration::from_secs(5);

/// Mock server: serves one streamed SSE completion per request, recording bodies.
pub struct MockServer {
    pub base_url: String,
    pub requests: mpsc::Receiver<String>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    /// Bind an ephemeral port and serve `replies` in order.
    pub fn start(replies: Vec<Reply>, chunked: bool) -> Self {
        Self::start_with_hook(replies,chunked,|_|{})
    }
    pub fn start_with_hook(replies:Vec<Reply>,chunked:bool,hook:impl Fn(usize)+Send+'static)->Self{
        let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind mock server");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));

        let (sender, requests) = mpsc::channel();
        let handle = thread::spawn(move || {
            let mut replies=replies.into_iter().peekable();let mut i=0;
            while let Some(mut reply)=replies.next() {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                let body = match read_request(&mut stream) {
                    Ok(body) => body,
                    Err(_) => return,
                };
                let primary=primary_request(&body);
                let _ = sender.send(body);
                hook(i);i+=1;
                if let Some(initial)=primary{
                    let scope=reply.text.and_then(scope_fixture);
                    if let Some(scope)=scope.filter(|scope|scope["reply"].is_null()&&scope["reaction"].is_null()){
                        reply=replies.next().expect("scope fixture needs its first response");
                        reply=primary_fixture_reply(scope,reply);
                    }else if !initial||reply.tool_call.is_none(){
                        reply=primary_fixture_reply(serde_json::json!({}),reply);
                    }
                }
                let _ = write_sse(&mut stream, &reply, chunked);
            }
        });

        MockServer { base_url, requests, handle: Some(handle) }
    }

    pub fn start_raw(replies:Vec<Vec<serde_json::Value>>)->Self{
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url=format!("http://{}",listener.local_addr().unwrap());
        let (sender,requests)=mpsc::channel();
        let handle=thread::spawn(move||{
            let mut replies=replies.into_iter();
            while let Some(mut reply)=replies.next() {
                let Ok((mut stream,_))=listener.accept()else{return;};
                let Ok(body)=read_request(&mut stream)else{return;};
                let primary=primary_request(&body);
                let _=sender.send(body);
                if let Some(initial)=primary{
                    let scope=raw_scope(&reply);
                    if let Some(scope)=scope.filter(|scope|scope["reply"].is_null()&&scope["reaction"].is_null()){
                        reply=replies.next().expect("scope fixture needs first raw response");
                        reply=primary_raw_reply(scope,reply);
                    }else if !initial||reply.iter().all(|c|c["choices"][0]["delta"]["tool_calls"].is_null()){reply=primary_raw_reply(serde_json::json!({}),reply);}
                }
                let mut payload=reply.iter().map(event).collect::<String>();payload.push_str("data: [DONE]\n\n");
                let _=write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",payload.len(),payload);
                let _=stream.flush();
            }
        });
        Self{base_url,requests,handle:Some(handle)}
    }

    /// Bind an ephemeral port and answer the next request with a plain HTTP error
    /// status instead of a streamed completion. The server thread returns after that
    /// one response, so [`MockServer::stop`] still joins it.
    pub fn start_failing(status: u16, body: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("failed to bind mock server");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        // Owned so the body can move into the server thread.
        let body = body.to_string();

        let (sender, requests) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(_) => return,
            };
            let _ = sender.send(read_request(&mut stream).unwrap_or_default());
            let _ = write_error(&mut stream, status, &body);
        });

        MockServer { base_url, requests, handle: Some(handle) }
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Test-side adapter only: legacy fixture pairs describe one initial
/// decision, now serialized as a single actual provider response. Recorded
/// requests remain actual network traffic, never synthetic assessor traces.
fn primary_request(body:&str)->Option<bool>{
    let request=serde_json::from_str::<serde_json::Value>(body).ok()?;
    if !request["messages"][0]["content"].as_str()?.starts_with("You are Agent Max's conversational decision engine"){return None;}
    let content=&request["messages"][1]["content"];
    let data:serde_json::Value=serde_json::from_str(content.as_str().or_else(||content[0]["text"].as_str())?).ok()?;
    Some(data["current_scope"].is_null())
}
fn scope_fixture(text:&str)->Option<serde_json::Value>{
    let value=serde_json::from_str::<serde_json::Value>(text).ok()?;
    value.get("intent").is_some().then_some(value)
}
fn raw_scope(chunks:&[serde_json::Value])->Option<serde_json::Value>{
    chunks.iter().find_map(|c|c["choices"][0]["delta"]["content"].as_str().and_then(scope_fixture))
}
fn primary_value(mut scope:serde_json::Value,response:serde_json::Value)->serde_json::Value{
    use serde_json::json;
    if scope["intent"]=="act"&&scope.get("action_for").is_none(){
        let mut targets=scope["evidence_for"].as_array().cloned().unwrap_or_default();
        if let Some(calls)=response["calls"].as_array(){for c in calls{
            let target=if c["name"]=="create_workspace"{&c["arguments"]["name"]}else{&c["arguments"]["workspace"]};
            if target.is_string()&&!targets.contains(target){targets.push(target.clone());}
        }}
        scope["action_for"]=json!(targets);
    }
    let mut result=json!({"holds":[],"lift_for":[],"action_for":[],"evidence_for":[],"evidence_needs":[],"portfolio_status":false,"planning_for":[],"stop_for":[],"response":response});
    for key in ["holds","lift_for","action_for","evidence_for","evidence_needs","portfolio_status","planning_for","stop_for"]{if let Some(value)=scope.get(key){result[key]=value.clone();}}
    result
}
fn wire_reply(value:serde_json::Value)->Reply{
    Reply{text:Some(Box::leak(value.to_string().into_boxed_str())),tool_call:None}
}
fn primary_fixture_reply(mut scope:serde_json::Value,reply:Reply)->Reply{
    use serde_json::{json,Value};
    if let Some((name,args))=reply.tool_call{
        return wire_reply(primary_value(scope,json!({"kind":"operations","calls":[{"name":name,"arguments":serde_json::from_str::<Value>(args).unwrap_or(Value::Null)}]})));
    }
    let Some(text)=reply.text else{return reply;};
    if let Ok(v)=serde_json::from_str::<Value>(text){
        if v.get("response").is_some(){return reply;}
        if let Some(calls)=v.get("calls"){return wire_reply(primary_value(scope,json!({"kind":"operations","calls":calls})));}
        if v.get("intent").is_some(){scope=v;}
    }
    if let Some(emoji)=scope["reaction"].as_str(){return wire_reply(primary_value(scope.clone(),json!({"kind":"reaction","emoji":emoji})));}
    let text=scope["reply"].as_str().unwrap_or(text);
    wire_reply(primary_value(scope.clone(),json!({"kind":"reply","text":text})))
}
fn primary_raw_reply(scope:serde_json::Value,reply:Vec<serde_json::Value>)->Vec<serde_json::Value>{
    use serde_json::{json,Value};
    let mut calls=std::collections::BTreeMap::<u64,(String,String)>::new();
    for chunk in &reply {
        if let Some(parts)=chunk["choices"][0]["delta"]["tool_calls"].as_array(){
            for part in parts{
                let entry=calls.entry(part["index"].as_u64().unwrap_or_default()).or_default();
                if let Some(name)=part["function"]["name"].as_str(){entry.0.push_str(name);}
                if let Some(args)=part["function"]["arguments"].as_str(){entry.1.push_str(args);}
            }
        }
    }
    let value=if !calls.is_empty(){
        let calls:Vec<_>=calls.into_values().map(|(name,args)|json!({"name":name,"arguments":serde_json::from_str::<Value>(&args).unwrap_or(Value::Null)})).collect();
        primary_value(scope,json!({"kind":"operations","calls":calls}))
    }else{
        let mut text=String::new();for chunk in &reply{if let Some(delta)=chunk["choices"][0]["delta"]["content"].as_str(){text.push_str(delta);}}
        if text.is_empty(){return reply;}
        let converted=primary_fixture_reply(scope,Reply{text:Some(Box::leak(text.into_boxed_str())),tool_call:None});
        serde_json::from_str(converted.text.unwrap()).unwrap()
    };
    vec![json!({"choices":[{"delta":{"content":value.to_string()},"finish_reason":"stop"}]})]
}
pub fn capability_schemas(request:&serde_json::Value)->serde_json::Value {
    if let Some(tools)=request.get("tools"){return tools.clone();}
    let content=&request["messages"][1]["content"];
    let content=content.as_str().or_else(||content[0]["text"].as_str());
    serde_json::from_str::<serde_json::Value>(content.unwrap_or("")).ok().and_then(|r|r["capabilities"].as_array().map(|specs|serde_json::json!(specs.iter().map(|f|serde_json::json!({"function":f})).collect::<Vec<_>>()))).unwrap_or(serde_json::Value::Null)
}
/// The live fixture-server binary: the same one a human runs to launch the GUI
/// against the checked-in recordings.
pub struct FixtureServer {
    base_url: String,
    child: Option<std::process::Child>,
}

impl FixtureServer {
    /// Start `fixture-server` on the recordings in `dir` and read the base URL it
    /// prints before it begins serving.
    pub fn start(dir: &Path) -> Self {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_fixture_server"))
            .arg(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("failed to spawn the fixture-server binary");

        let base_url = read_base_url(child.stdout.as_mut().expect("fixture-server stdout should be piped"));

        FixtureServer { base_url, child: Some(child) }
    }

    /// The base URL to point `AGENT_BASE_URL` at.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Read the `AGENT_BASE_URL=...` line the fixture server prints first.
fn read_base_url(stdout: &mut impl Read) -> String {
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("failed to read the fixture server's base URL line");

    line.trim()
        .strip_prefix("AGENT_BASE_URL=")
        .map(str::to_string)
        .unwrap_or_else(|| panic!("fixture server should print its base URL first, got {line:?}"))
}

/// Temp workspace the agent runs against, removed when dropped.
pub struct TempWorkspace(PathBuf);

impl TempWorkspace {
    pub fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "agent-core-event-order-{label}-{}-{}",
            std::process::id(),
            nanos()
        ));
        std::fs::create_dir_all(&path).expect("failed to create temp workspace");
        TempWorkspace(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

/// Read one HTTP request, returning its JSON body. Used by the mock server for
/// every request it serves.
pub fn read_request(stream: &mut TcpStream) -> std::io::Result<String> {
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

/// Write one streamed SSE completion, flushing every event as it goes out.
pub fn write_sse(stream: &mut TcpStream, reply: &Reply, chunked: bool) -> std::io::Result<()> {
    let mut payload = String::new();

    if let Some((name, arguments)) = reply.tool_call {
        let first = serde_json::json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "call_write_1", "type": "function",
                "function": { "name": name, "arguments": "" } }] } }],
        });
        let rest = serde_json::json!({
            "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": arguments } }] },
                "finish_reason": "tool_calls" }],
        });
        payload.push_str(&event(&first));
        payload.push_str(&event(&rest));
    }

    if let Some(text) = reply.text {
        let chunk = serde_json::json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] });
        payload.push_str(&event(&chunk));
    }
    payload.push_str("data: [DONE]\n\n");

    if chunked {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")?;
        for chunk in split_chunks(&payload) {
            stream.write_all(format!("{:x}\r\n{}\r\n", chunk.len(), chunk).as_bytes())?;
            stream.flush()?;
        }
        stream.write_all(b"0\r\n\r\n")?;
    } else {
        stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                payload.len(),
                payload
            )
            .as_bytes(),
        )?;
        stream.flush()?;
    }
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

fn event(value: &serde_json::Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(value).expect("chunk serialization"))
}

/// Write one plain HTTP error response. The client only reads the status code,
/// so the reason phrase stays generic.
pub fn write_error(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    stream.write_all(
        format!(
            "HTTP/1.1 {status} Error\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body,
        )
        .as_bytes(),
    )?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

/// Split a payload so chunks never exceed 256 bytes, exercising partial reads.
fn split_chunks(payload: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let bytes = payload.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        let end = (start + 256).min(bytes.len());
        let mut end = end;
        while !payload.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(payload[start..end].to_string());
        start = end;
    }
    chunks
}

/// Pull the next recorded request body out of the mock server.
pub fn request_from(server: &mut MockServer) -> serde_json::Value {
    let body = server.requests.recv().expect("expected another chat-completions request");
    serde_json::from_str(&body).unwrap_or_else(|err| panic!("request JSON ({err}): {body}"))
}

/// Spawn agent-core in `workspace`, feed `requests` to its stdin in order plus a
/// shutdown, and collect the emitted events. Requests are served in the order
/// they are written, so a test can mix turns with other requests in one launch.
pub fn run_requests(workspace: &Path, base_url: &str, requests: &[Request]) -> (Vec<Event>, Option<i32>, String) {
    let mut lines: Vec<String> = requests
        .iter()
        .map(|request| serde_json::to_string(request).expect("request serialization"))
        .collect();
    lines.push(r#"{"type":"shutdown"}"#.to_string());

    run_stdin(workspace, base_url, &lines)
}

/// Spawn agent-core in `workspace`, feed `stdin_lines` to its stdin verbatim, close
/// stdin, and collect the emitted events. Nothing is appended, so a test can leave
/// out an approval answer or a shutdown and watch how the agent handles the gap.
///
/// `AGENT_BASE_URL` is set to `base_url` and `AGENT_MODEL`/`AGENT_API_KEY` to the harness
/// values ([`ENV_MODEL`] and a fixed test key), so a test decides what the workspace's own
/// `.pi/settings.json` has to win against.
///
/// The launch is held to [`RUN_BUDGET`]: a watchdog kills an agent still running past it, and
/// the elapsed time is asserted, so a hung agent fails here instead of stalling the suite.
pub fn run_stdin(workspace: &Path, base_url: &str, stdin_lines: &[String]) -> (Vec<Event>, Option<i32>, String) {
    run_stdin_with_env(workspace, base_url, stdin_lines, &[])
}

/// [`run_stdin`] with `extra_env` handed to the launch on top of the harness's own variables,
/// so a test can set one launch's setting — a context byte budget, say — and nothing else.
pub fn run_stdin_with_env(
    workspace: &Path,
    base_url: &str,
    stdin_lines: &[String],
    extra_env: &[(&str, String)],
) -> (Vec<Event>, Option<i32>, String) {
    let started = Instant::now();
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-core"));
    command
        .current_dir(workspace)
        .env("AGENT_BASE_URL", base_url)
        .env("AGENT_MODEL", ENV_MODEL)
        .env("AGENT_API_KEY", "test-key")
        // The launch's own settings travel with it, on top of the harness's three.
        .envs(extra_env.iter().map(|(name, value)| (*name, value.clone())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());

    let child = Arc::new(Mutex::new(command.spawn().expect("failed to spawn agent-core binary")));

    {
        let mut stdin = child.lock().expect("agent lock").stdin.take().expect("stdin should be piped");
        for line in stdin_lines {
            writeln!(stdin, "{line}").expect("failed to write a stdin line");
        }
        stdin.flush().expect("failed to flush stdin");
    }

    // The watchdog: past the budget, a still-running agent is killed rather than waited on.
    // An agent that has already exited is left alone, so a fast launch is never disturbed.
    // Approved tasks launch Git and a real verification subprocess.
    let budget = if stdin_lines.iter().any(|line| line.contains("run_approved_task") || line.contains("accept_proposal")) {
        Duration::from_secs(10)
    } else { RUN_BUDGET };
    let overrun = Arc::new(AtomicBool::new(false));
    {
        let watched = Arc::clone(&child);
        let flagged = Arc::clone(&overrun);
        thread::spawn(move || {
            thread::sleep(budget);
            let Ok(mut guard) = watched.lock() else {
                return;
            };
            if !guard.try_wait().is_ok_and(|status| status.is_some()) && guard.kill().is_ok() {
                flagged.store(true, Ordering::SeqCst);
            }
        });
    }

    let mut stdout = child.lock().expect("agent lock").stdout.take().expect("stdout should be piped");
    let mut collected = String::new();
    stdout.read_to_string(&mut collected).expect("failed to read agent-core stdout");
    let status = child.lock().expect("agent lock").wait().ok().and_then(|status| status.code());

    let elapsed = started.elapsed();
    let killed = overrun.load(Ordering::SeqCst);
    assert!(
        elapsed <= budget,
        "agent-core should answer within {budget:?}, took {elapsed:?}{}",
        if killed { " (it was killed on overrun)" } else { "" }
    );

    let events = collected
        .lines()
        .map(|line| serde_json::from_str::<Event>(line).unwrap_or_else(|err| panic!("bad event line {line:?}: {err}")))
        .collect();

    (events, status, collected)
}

/// Spawn agent-core in `workspace`, feed `prompts` as consecutive `StartTurn`
/// requests plus a shutdown, and collect the emitted events.
pub fn run_turns(workspace: &Path, base_url: &str, prompts: &[&str]) -> (Vec<Event>, Option<i32>, String) {
    run_turns_with_env(workspace, base_url, prompts, &[])
}

/// [`run_turns`] with `extra_env` handed to the launch, so a test can give one launch its own
/// settings — a context byte budget, say — while every other harness value stays as it was.
pub fn run_turns_with_env(
    workspace: &Path,
    base_url: &str,
    prompts: &[&str],
    extra_env: &[(&str, String)],
) -> (Vec<Event>, Option<i32>, String) {
    let requests: Vec<Request> = prompts
        .iter()
        .map(|prompt| Request::StartTurn { prompt: (*prompt).to_string() })
        .collect();

    let mut lines: Vec<String> = requests
        .iter()
        .map(|request| serde_json::to_string(request).expect("request serialization"))
        .collect();
    lines.push(r#"{"type":"shutdown"}"#.to_string());

    run_stdin_with_env(workspace, base_url, &lines, extra_env)
}


/// Spawn agent-core in `workspace`, feed one turn plus a shutdown, and collect events.
pub fn run_turn(workspace: &Path, base_url: &str, prompt: &str) -> (Vec<Event>, Option<i32>, String) {
    run_turns(workspace, base_url, &[prompt])
}
