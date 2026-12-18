mod support;
use protocol::{Event, Request, desk::Proposal};
use support::{request_from, run_stdin_with_env, MockServer, Reply, TempWorkspace};
#[test]
fn desk_tools_propose_without_writing_or_dispatching() {
    let home = TempWorkspace::new("desk-home");
    let workspace = TempWorkspace::new("desk-repo");
    let desk = home.path().join(".pi/desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(home.path().join(".pi/workspaces.json"), serde_json::json!([workspace.path()]).to_string()).unwrap();
    let direction = workspace.path().join("PROJECT_DIRECTION.md");
    std::fs::write(&direction, "Original").unwrap();
    let args: &'static str = Box::leak(serde_json::json!({
        "workspace":workspace.path().canonicalize().unwrap(),"content":"New direction","summary":"Next priority"
    }).to_string().into_boxed_str());
    let inspect: &'static str = Box::leak(serde_json::json!({"workspace":workspace.path().canonicalize().unwrap()}).to_string().into_boxed_str());
    let mut server = MockServer::start(vec![
        Reply { text: None, tool_call: Some(("inspect_workspace", inspect)) },
        Reply { text: None, tool_call: Some(("propose_direction_update", args)) },
        Reply { text: None, tool_call: Some(("exec", r#"{"command":"touch escaped"}"#)) },
        Reply { text: Some("Proposed; waiting for approval."), tool_call: None },
    ], false);
    let lines = [
        serde_json::to_string(&Request::StartTurn { prompt: "Recommend next priority".into() }).unwrap(),
        r#"{"type":"shutdown"}"#.into(),
    ];
    let (events, code, _) = run_stdin_with_env(&desk, &server.base_url, &lines, &[("HOME",home.path().display().to_string())]);
    assert_eq!(code, Some(0));
    assert!(events.iter().any(|event| matches!(event, Event::DeskProposal {
        proposal: Proposal::Direction {content, expected: Some(expected), ..}, ..
    } if content == "New direction" && expected == "Original")));
    assert_eq!(std::fs::read_to_string(direction).unwrap(), "Original");
    assert!(events.iter().any(|e| matches!(e, Event::ToolResult{name,output,..} if name == "inspect_workspace" && output.contains("Original") && output.contains("verification"))));
    assert!(!desk.join("escaped").exists());
    assert!(events.iter().any(|e| matches!(e, Event::ToolResult{name,output,..} if name == "exec" && output.starts_with("error:"))));
    let request = request_from(&mut server);
    let names: Vec<_> = request["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["inspect_workspace","propose_direction_update","propose_workspace_dispatch"]);
    assert!(desk.join("sessions").is_dir());
    assert!(!desk.join(".pi/sessions").exists());
}
