mod support;
use protocol::Event;
use serde_json::Value;
use std::net::TcpListener;
use support::{read_request, run_turn, write_error, write_sse, Reply, TempWorkspace};

#[test]
fn context_error_retries_with_a_smaller_tool_result_in_the_same_turn() {
    let workspace = TempWorkspace::new("overflow");
    std::fs::write(workspace.path().join("large"), "test output\n".repeat(800)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for request in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let body = read_request(&mut stream).unwrap();
            bodies.push(serde_json::from_str::<Value>(&body).unwrap());
            match request {
                0 => write_sse(
                    &mut stream,
                    &Reply {
                        text: None,
                        tool_call: Some(("read", r#"{"path":"large"}"#)),
                    },
                    false,
                ),
                1 => write_error(
                    &mut stream,
                    400,
                    r#"{"error":{"code":"context_length_exceeded"}}"#,
                ),
                _ => write_sse(
                    &mut stream,
                    &Reply {
                        text: Some("Recovered"),
                        tool_call: None,
                    },
                    false,
                ),
            }
            .unwrap();
        }
        bodies
    });
    let (events, _, _) = run_turn(workspace.path(), &url, "Inspect large");
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { turn_id: 1 })),
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::ToolCall { .. }))
            .count(),
        1
    );
    let bodies = server.join().unwrap();
    let initial = &bodies[1]["messages"];
    let retry = &bodies[2]["messages"];
    assert_eq!(initial[1], retry[1]);
    assert_eq!(initial[2], retry[2]);
    assert_eq!(initial[3]["tool_call_id"], retry[3]["tool_call_id"]);
    assert!(retry[3]["content"].as_str().unwrap().contains("omitted"));
    assert!(retry.to_string().len() < initial.to_string().len());
}

#[test]
fn irreducible_prompt_is_not_retried_forever() {
    let workspace = TempWorkspace::new("overflow-minimal");
    let server = support::MockServer::start_failing(400, "maximum context length exceeded");
    let (events, _, _) = run_turn(workspace.path(), &server.base_url, "keep my full prompt");
    assert!(
        matches!(events.last(), Some(Event::TurnFailed{error,..}) if error.contains("maximum context length"))
    );
}
