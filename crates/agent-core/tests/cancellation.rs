//! Real worker cancellation while awaiting HTTP response headers and rejection
//! of a stale Stop after the next conversation turn has already started.
mod support;

use protocol::{Event, Request};
use std::{io::{BufRead, BufReader, Write}, net::TcpListener, process::{Child, Command, Stdio}, sync::mpsc, thread, time::{Duration, Instant}};
use support::TempWorkspace;

struct Process(Child);
impl Drop for Process { fn drop(&mut self) { let _=self.0.kill(); let _=self.0.wait(); } }
fn send(child:&mut Child,request:Request) {
    let stdin=child.stdin.as_mut().unwrap();
    writeln!(stdin,"{}",serde_json::to_string(&request).unwrap()).unwrap();
    stdin.flush().unwrap();
}
fn until(rx:&mpsc::Receiver<Event>,predicate:impl Fn(&Event)->bool)->Vec<Event>{
    let end=Instant::now()+Duration::from_secs(3);
    let mut events=vec![];
    loop {
        let event=rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("worker event before timeout");
        let done=predicate(&event);events.push(event);
        if done {return events;}
    }
}

#[test]
fn preheader_stop_is_bounded_and_old_turn_cannot_cancel_the_next() {
    let workspace=TempWorkspace::new("cancel-preheader");
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url=format!("http://{}",listener.local_addr().unwrap());
    let (ready_tx,ready_rx)=mpsc::channel();let (release_tx,release_rx)=mpsc::channel();
    let server=thread::spawn(move|| {
        let (mut first,_)=listener.accept().unwrap();support::read_request(&mut first).unwrap();ready_tx.send(1).unwrap();
        // No headers, or even status line, until after the client cancels.
        let _=release_rx.recv_timeout(Duration::from_secs(5));drop(first);
        let (mut second,_)=listener.accept().unwrap();support::read_request(&mut second).unwrap();ready_tx.send(2).unwrap();
        let _=release_rx.recv_timeout(Duration::from_secs(5));
        let body="data: {\"choices\":[{\"delta\":{\"content\":\"second still works\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let _=write!(second,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
    });
    let mut process=Process(Command::new(env!("CARGO_BIN_EXE_agent-core"))
        .current_dir(workspace.path()).env("AGENT_BASE_URL",base_url).env("AGENT_MODEL","test-model").env("AGENT_API_KEY","test-key")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let stdout=process.0.stdout.take().unwrap();let (tx,rx)=mpsc::channel();
    let reader=thread::spawn(move||for line in BufReader::new(stdout).lines().map_while(Result::ok){if let Ok(event)=serde_json::from_str(&line){if tx.send(event).is_err(){break;}}});
    send(&mut process.0,Request::StartTurn{prompt:"first".into()});
    until(&rx,|e|matches!(e,Event::TurnStarted{turn_id:1,..}));
    assert_eq!(ready_rx.recv_timeout(Duration::from_secs(3)).unwrap(),1);
    let start=Instant::now();send(&mut process.0,Request::Cancel{turn_id:1});
    until(&rx,|e|matches!(e,Event::TurnCancelled{turn_id:1}));
    assert!(start.elapsed()<Duration::from_secs(1),"Stop must not wait for response headers");
    release_tx.send(()).unwrap();
    send(&mut process.0,Request::StartTurn{prompt:"second".into()});
    until(&rx,|e|matches!(e,Event::TurnStarted{turn_id:2,..}));
    assert_eq!(ready_rx.recv_timeout(Duration::from_secs(3)).unwrap(),2);
    send(&mut process.0,Request::Cancel{turn_id:1}); // stale cancellation
    thread::sleep(Duration::from_millis(150));release_tx.send(()).unwrap();
    let events=until(&rx,|e|matches!(e,Event::TurnCompleted{turn_id:2}|Event::TurnCancelled{turn_id:2}|Event::TurnFailed{turn_id:2,..}));
    assert!(events.iter().any(|e|matches!(e,Event::TurnCompleted{turn_id:2})),"stale Stop affected new turn: {events:?}");
    assert!(events.iter().any(|e|matches!(e,Event::AssistantDelta{text,..} if text.contains("second still works"))));
    send(&mut process.0,Request::Shutdown);assert!(process.0.wait().unwrap().success());server.join().unwrap();reader.join().unwrap();
}

#[test]
fn stopped_verification_has_no_false_failure_or_commit() {
    let workspace=TempWorkspace::new("cancel-verify");
    assert!(Command::new("git").args(["init","-q"]).current_dir(workspace.path()).status().unwrap().success());
    std::fs::write(workspace.path().join("PROJECT_DIRECTION.md"),"## Verify Command\nsleep 30\n").unwrap();
    let mut server=support::MockServer::start(vec![support::Reply{text:Some("Ready for verification"),tool_call:None}],false);
    let mut process=Process(Command::new(env!("CARGO_BIN_EXE_agent-core"))
        .current_dir(workspace.path()).env("AGENT_BASE_URL",&server.base_url).env("AGENT_MODEL","test-model").env("AGENT_API_KEY","test-key")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
    let stdout=process.0.stdout.take().unwrap();let (tx,rx)=mpsc::channel();
    let reader=thread::spawn(move||for line in BufReader::new(stdout).lines().map_while(Result::ok){if let Ok(event)=serde_json::from_str(&line){if tx.send(event).is_err(){break;}}});
    send(&mut process.0,Request::RunApprovedTask{title:"Fixture".into(),description:"Verify the fixture".into()});
    let mut events=until(&rx,|e|matches!(e,Event::ToolCall{turn_id:1,name,..} if name=="verify"));
    send(&mut process.0,Request::Cancel{turn_id:1});
    events.extend(until(&rx,|e|matches!(e,Event::TurnCancelled{turn_id:1})));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..}|Event::VerificationCommitted{..}|Event::CommitResult{..})),"stopped check must not be a failure or a commit: {events:?}");
    assert!(std::fs::read_dir(workspace.path().join(".pi/sessions")).unwrap().filter_map(Result::ok).any(|entry|entry.path().join("pending.json").is_file()));
    send(&mut process.0,Request::Shutdown);assert!(process.0.wait().unwrap().success());server.stop();reader.join().unwrap();
}
