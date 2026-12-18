mod support;
use protocol::{Event, Request};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use support::{MockServer, Reply, TempWorkspace, request_from, run_stdin_with_env};
fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid"
            ])
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}
fn fixture(label: &str) -> (TempWorkspace, TempWorkspace, PathBuf, PathBuf) {
    let home = TempWorkspace::new(&format!("research-{label}-home"));
    let workspace = TempWorkspace::new(&format!("research-{label}-repo"));
    let desk = home.path().join(".pi/desk");
    fs::create_dir_all(&desk).unwrap();
    let root = workspace.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn retry_count(n:u32)->u32 { n+1 } // UNIQUE_RAW_FIXTURE\n",
    )
    .unwrap();
    fs::write(root.join(".env"), "API_KEY=PRIVATE_HIDDEN_FIXTURE\n").unwrap();
    fs::write(
        root.join("src/credentials.json"),
        "{\"token\":\"PRIVATE_CONFIG_FIXTURE\"}",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Initial fixture"]);
    git(&root, &["tag", "v0.4.0"]);
    fs::write(
        home.path().join(".pi/workspaces.json"),
        json!([root]).to_string(),
    )
    .unwrap();
    (home, workspace, desk, root)
}
fn leak(v: serde_json::Value) -> &'static str {
    Box::leak(v.to_string().into_boxed_str())
}
fn turn(prompt: &str) -> String {
    serde_json::to_string(&Request::StartTurn {
        prompt: prompt.into(),
    })
    .unwrap()
}
#[test]
fn direct_source_answers_actual_code_without_approval_and_persists_only_evidence() {
    let (home, _workspace, desk, root) = fixture("direct");
    let args = leak(json!({"workspace":root,"operation":"read","path":"src/lib.rs"}));
    let hidden = leak(json!({"workspace":root,"operation":"read","path":".env"}));
    let mut server = MockServer::start(
        vec![
            Reply {
                text: None,
                tool_call: Some(("source_workspace", args)),
            },
            Reply {
                text: None,
                tool_call: Some(("source_workspace", hidden)),
            },
            Reply {
                text: Some("Off-by-one in src/lib.rs:1."),
                tool_call: None,
            },
            Reply {
                text: Some("I remember the finding."),
                tool_call: None,
            },
        ],
        false,
    );
    let lines = [
        turn("What's wrong with retry_count?"),
        turn("What did we find?"),
        r#"{"type":"shutdown"}"#.into(),
    ];
    let (events, code, _) = run_stdin_with_env(
        &desk,
        &server.base_url,
        &lines,
        &[("HOME", home.path().display().to_string())],
    );
    assert_eq!(code, Some(0));
    let req1 = request_from(&mut server);
    assert!(req1["tools"].to_string().contains("source_workspace"));
    let req2 = request_from(&mut server);
    assert!(req2.to_string().contains("UNIQUE_RAW_FIXTURE"),"{}",req2["messages"].as_array().unwrap().last().unwrap());
    assert!(!req2.to_string().contains("PRIVATE_HIDDEN_FIXTURE"));
    let req3 = request_from(&mut server);
    assert!(req3.to_string().contains("eligible source catalog"));
    let req4 = request_from(&mut server);
    assert!(!req4.to_string().contains("UNIQUE_RAW_FIXTURE"));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="source_workspace"&&output.contains("src/lib.rs:1-1")&&!output.contains("UNIQUE_RAW_FIXTURE"))));
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::DeskProposal { .. } | Event::ApprovalRequest { .. } | Event::FilesChanged { .. }
    )));
    assert_eq!(
        protocol::evidence::snapshot(&root).tags_at_head,
        vec!["v0.4.0"]
    );
}
#[test]
fn independent_investigator_uses_builder_provider_and_only_report_reaches_desk() {
    let (home, _workspace, desk, root) = fixture("independent");
    let mut builder = MockServer::start(
        vec![
            Reply {
                text: None,
                tool_call: Some(("source", r#"{"operation":"read","path":"src/lib.rs"}"#)),
            },
            Reply {
                text: Some("The function adds one at src/lib.rs:1; no check was run."),
                tool_call: None,
            },
        ],
        false,
    );
    fs::create_dir_all(root.join(".pi")).unwrap();
    fs::write(root.join(".pi/settings.json"),json!({"base_url":builder.base_url,"model":"builder-model","api_key":"builder-fixture-key"}).to_string()).unwrap();
    let args = leak(json!({"workspace":root,"question":"What's wrong with retry_count?"}));
    let direct = leak(json!({"workspace":root,"operation":"read","path":"src/lib.rs"}));
    let mut desk_server = MockServer::start(
        vec![
            Reply {
                text: None,
                tool_call: Some(("source_workspace", direct)),
            },
            Reply {
                text: None,
                tool_call: Some(("investigate_workspace", args)),
            },
            Reply {
                text: Some("Source investigator found off-by-one at src/lib.rs:1."),
                tool_call: None,
            },
        ],
        false,
    );
    let lines = [
        turn("What's wrong with retry_count?"),
        r#"{"type":"shutdown"}"#.into(),
    ];
    let (events, code, _) = run_stdin_with_env(
        &desk,
        &desk_server.base_url,
        &lines,
        &[("HOME", home.path().display().to_string())],
    );
    assert_eq!(code, Some(0));
    let _ = request_from(&mut desk_server);
    let second = request_from(&mut desk_server);
    assert!(second.to_string().contains("Builder provider"));
    let third = request_from(&mut desk_server);
    assert!(third.to_string().contains("adds one"));
    assert!(!third.to_string().contains("UNIQUE_RAW_FIXTURE"));
    let b1 = request_from(&mut builder);
    assert_eq!(b1["model"], "builder-model");
    let tools = b1["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["function"]["name"], "source");
    let b2 = request_from(&mut builder);
    assert!(b2.to_string().contains("UNIQUE_RAW_FIXTURE"));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="investigate_workspace"&&output.contains("src/lib.rs:1-1"))));
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::DeskProposal { .. } | Event::ApprovalRequest { .. } | Event::FilesChanged { .. }
    )));
    assert!(!root.join("escape").exists());
}

#[test]
fn busy_worker_cannot_overwrite_newly_approved_direction() {
    let (_home, _workspace, _desk, root) = fixture("direction");
    let original = "## Goal\nOriginal goal\n## Verify Command\ntrue\n";
    fs::write(root.join("PROJECT_DIRECTION.md"), original).unwrap();
    let changed = root.clone();
    let approved = "## Goal\nHuman changed milestone while task ran\n## Verify Command\ntrue\n";
    let mut server = MockServer::start_with_hook(
        vec![
            Reply {
                text: None,
                tool_call: Some((
                    "write",
                    r#"{"path":"PROJECT_DIRECTION.md","content":"stale worker replacement"}"#,
                )),
            },
            Reply {
                text: Some("Could not alter newer Direction."),
                tool_call: None,
            },
        ],
        false,
        move |index| {
            if index == 0 {
                protocol::direction::write_if_unchanged(&changed, Some(original), approved)
                    .unwrap();
            }
        },
    );
    let lines = [
        serde_json::to_string(&Request::RunApprovedTask {
            title: "Implement task".into(),
            description: "Work on fixture".into(),
        })
        .unwrap(),
        r#"{"type":"shutdown"}"#.into(),
    ];
    let (events, code, _) = support::run_stdin(&root, &server.base_url, &lines);
    assert_eq!(code, Some(0));
    assert_eq!(
        fs::read_to_string(root.join("PROJECT_DIRECTION.md")).unwrap(),
        approved
    );
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="write"&&output.contains("Direction changed"))));
    let _ = request_from(&mut server);
    let _ = request_from(&mut server);
}
