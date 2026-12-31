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
    assert!(
        req2.to_string().contains("UNIQUE_RAW_FIXTURE"),
        "{}",
        req2["messages"].as_array().unwrap().last().unwrap()
    );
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
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("PROJECT_DIRECTION.md")&&error.contains("preserved"))));
    assert_eq!(events.iter().filter(|e|matches!(e,Event::ToolCall{..})).count(),1);
    let _ = request_from(&mut server);
}

#[test]
fn direct_isolated_task_cannot_import_shell_or_typed_writes_outside_named_paths() {
    let (home, _workspace, _desk, root) = fixture("direct-guard");
    fs::write(
        root.join("PROJECT_DIRECTION.md"),
        "## Goal\nFix\n## Verify Command\ntrue\n",
    )
    .unwrap();
    git(&root, &["add", "PROJECT_DIRECTION.md"]);
    git(&root, &["commit", "-qm", "Direction"]);
    let proposal = protocol::desk::Proposal::Dispatch {
        workspace: root.display().to_string(),
        action: protocol::desk::DispatchAction::Task,
        prompt: Some("Fix src/lib.rs only.".into()),
        expected_direction: protocol::direction::read_authoritative(&root).unwrap(),
        expected_revision: protocol::revision::capture(&root),
    };
    let guard = protocol::desk::DirectTaskGuard::from_proposal(&proposal,vec!["src/lib.rs".into()]).unwrap();
    assert_eq!(guard.named_paths, vec!["src/lib.rs"]);
    fs::write(root.join("independent-change.rs"), "separate change").unwrap();
    assert!(guard.validate(&root).is_err());
    fs::remove_file(root.join("independent-change.rs")).unwrap();
    assert!(guard.validate(&root).is_ok());
    let mut server = MockServer::start(
        vec![
            Reply {
                text: None,
                tool_call: Some(("exec", r#"{"command":"touch forbidden-shell-marker","outputs":["forbidden-shell-marker"]}"#)),
            },
            Reply {
                text: None,
                tool_call: Some(("write", r#"{"path":"other.rs","content":"forbidden"}"#)),
            },
            Reply {
                text: None,
                tool_call: Some((
                    "write",
                    r#"{"path":"src/lib.rs","content":"pub fn retry_count(n:u32)->u32 {n}"}"#,
                )),
            },
            Reply {
                text: Some("Fixed."),
                tool_call: None,
            },
        ],
        false,
    );
    let request = Request::RunDeskTask {
        proposal_id: "direct-fixture".into(),
        action: protocol::desk::DispatchAction::Task,
        title: "Desk task".into(),
        description: "Fix src/lib.rs only.".into(),
        authority:protocol::desk::TaskAuthority::Foreground{guard},
    };
    let (events, code, _) = run_stdin_with_env(
        &root,
        &server.base_url,
        &[
            serde_json::to_string(&request).unwrap(),
            r#"{"type":"shutdown"}"#.into(),
        ],
        &[("HOME", home.path().display().to_string())],
    );
    assert_eq!(code, Some(0));
    let initial = request_from(&mut server);
    assert!(initial["tools"].to_string().contains("\"name\":\"exec\""));
    assert!(!root.join("forbidden-shell-marker").exists());
    assert!(!root.join("other.rs").exists());
    assert!(
        fs::read_to_string(root.join("src/lib.rs"))
            .unwrap()
            .contains("{n}")
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::VerificationObserved { passed: true, .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequest { .. }))
    );
}

#[test]
fn source_uses_actual_caller_provider_not_fresh_changed_config() {
    let (home, _workspace, desk, root) = fixture("provider-pin");
    fs::create_dir_all(root.join(".pi")).unwrap();
    let different = "http://127.0.0.1:1/v1";
    let config =
        json!({"base_url":different,"model":"other-model","api_key":"other-key"}).to_string();
    fs::write(root.join(".pi/settings.json"), &config).unwrap();
    let global = home.path().join(".pi/settings.json");
    let args = leak(json!({"workspace":root,"operation":"read","path":"src/lib.rs"}));
    let mut server = MockServer::start_with_hook(
        vec![
            Reply {
                text: None,
                tool_call: Some(("source_workspace", args)),
            },
            Reply {
                text: Some("Source must stay on Builder."),
                tool_call: None,
            },
        ],
        false,
        move |i| {
            if i == 0 {
                fs::write(&global, &config).unwrap();
            }
        },
    );
    let (events, code, _) = run_stdin_with_env(
        &desk,
        &server.base_url,
        &[turn("Read source"), r#"{"type":"shutdown"}"#.into()],
        &[("HOME", home.path().display().to_string())],
    );
    assert_eq!(code, Some(0));
    let _ = request_from(&mut server);
    let second = request_from(&mut server);
    assert!(!second.to_string().contains("UNIQUE_RAW_FIXTURE"));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..} if name=="source_workspace" && output.contains("scoped"))));
}

#[test]
fn desk_symbol_search_matches_definition_and_reference_not_prefixes() {
    let (home, _workspace, desk, root) = fixture("symbol");
    fs::write(root.join("src/lib.rs"), "pub fn retry_count(n:u32)->u32 { n }\nfn retry_counter() {}\nfn apply() { retry_count(3); }\n// retry_count is a comment\nfn retry_counté() {}\n").unwrap();
    let args = leak(json!({"workspace":root,"operation":"search","symbol":true,"pattern":"retry_count"}));
    let mut server=MockServer::start(vec![Reply{text:None,tool_call:Some(("source_workspace",args))},Reply{text:Some("Found references."),tool_call:None}],false);
    let lines=[turn("Where is retry_count defined and used?"),r#"{"type":"shutdown"}"#.into()];
    let (_,status,_)=run_stdin_with_env(&desk,&server.base_url,&lines,&[("HOME",home.path().display().to_string())]);
    assert_eq!(status,Some(0));
    let _=request_from(&mut server);
    let req=request_from(&mut server);
    let output:serde_json::Value=serde_json::from_str(req["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).unwrap();
    let citations:Vec<_>=output["data"]["matches"].as_array().unwrap().iter().map(|m|m["citation"].as_str().unwrap()).collect();
    assert_eq!(citations,["src/lib.rs:1","src/lib.rs:3","src/lib.rs:4"]);
}

#[test]
fn direct_outcome_can_verify_new_work_without_saved_project_check() {
    let (home,_workspace,_desk,root)=fixture("direct-local-check");
    fs::create_dir_all(root.join(".pi")).unwrap();
    fs::write(root.join(".pi/settings.json"),r#"{"verify_command":"false"}"#).unwrap();
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"pub fn retry_count(n:u32)->u32 {n}"}"#))},
        Reply{text:Some("Implementation done."),tool_call:None},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -Fq '{n}' src/lib.rs","purpose":"Confirm identity implementation"}"#))},
        Reply{text:Some("Ready."),tool_call:None},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"direct-check".into(),action:protocol::desk::DispatchAction::Complete,title:"Requested outcome".into(),description:"Fix the identity behavior.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    assert!(request_from(&mut server)["tools"].to_string().contains("\"name\":\"local_check\""));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{command,passed:true,..}if command=="grep -Fq '{n}' src/lib.rs")));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(!root.join("PROJECT_DIRECTION.md").exists());
    assert!(!events.iter().any(|e|matches!(e,Event::ApprovalRequest{..})));
}

#[test]
fn failed_task_local_check_cannot_be_replaced_to_manufacture_commit() {
    let (home,_workspace,_desk,root)=fixture("direct-local-check-pin");
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"pub fn retry_count(n:u32)->u32 {n}"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"false","purpose":"An exact failing check"}"#))},
        Reply{text:Some("Done."),tool_call:None},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"true","purpose":"Make gate green"}"#))},
        Reply{text:Some("Done."),tool_call:None},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"direct-check-pin".into(),action:protocol::desk::DispatchAction::Complete,title:"Requested outcome".into(),description:"Fix identity.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    assert!(request_from(&mut server)["tools"].to_string().contains("local_check"));
    let verifies:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,..}=e{Some((command.as_str(),*passed))}else{None}).collect();
    assert_eq!(verifies,vec![("false",false),("false",false)]);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="local_check"&&output.contains("pinned"))));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(protocol::recovery::has_unresolved(&root));
}

#[test]
fn failed_confined_check_can_add_only_missing_scratch_and_run_exact_command() {
    let (home,_workspace,_desk,root)=fixture("direct-local-check-scratch");
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"pub fn retry_count(n:u32)->u32 {n}"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"printf temp > generated.tmp && grep -Fq '{n}' src/lib.rs","purpose":"Check actual identity, with disposable output"}"#))},
        Reply{text:Some("Done."),tool_call:None},
        Reply{text:None,tool_call:Some(("add_check_scratch",r#"{"scratch_outputs":[{"path":"../outside","kind":"file"}]}"#))},
        Reply{text:None,tool_call:Some(("add_check_scratch",r#"{"scratch_outputs":[{"path":"generated.tmp","kind":"file"}]}"#))},
        Reply{text:Some("Ready."),tool_call:None},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"direct-check-scratch".into(),action:protocol::desk::DispatchAction::Complete,title:"Requested outcome".into(),description:"Fix identity.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    let verifies:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,..}=e{Some((command.as_str(),*passed))}else{None}).collect();
    assert_eq!(verifies,vec![("printf temp > generated.tmp && grep -Fq '{n}' src/lib.rs",false),("printf temp > generated.tmp && grep -Fq '{n}' src/lib.rs",true)]);
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="add_check_scratch"&&output.starts_with("No scratch change"))));
    assert!(!root.join("generated.tmp").exists());
}

#[test]
fn retained_foreground_task_can_amend_after_restart_but_cannot_replace_check_or_adopt_dirt() {
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,_desk,root)=fixture("resume-owned");
    let guard=|paths:Vec<String>|DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:paths};
    let initial=Request::RunDeskTask{proposal_id:"original".into(),action:protocol::desk::DispatchAction::Complete,title:"First draft".into(),description:"Create draft".into(),authority:TaskAuthority::Foreground{guard:guard(vec!["src/lib.rs".into()])}};
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"draft"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -q amended src/lib.rs","purpose":"Check intended completion"}"#))},
        Reply{text:Some("Draft."),tool_call:None},
        Reply{text:Some("Still draft."),tool_call:None},
    ],false);
    let run=|request:&Request,server:&MockServer|run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]).0;
    let events=run(&initial,&server);
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{passed:false,..})));
    let (session,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    assert!(pending.check_history_complete);
    assert_eq!(pending.local_check.as_ref().unwrap().command,"grep -q amended src/lib.rs");
    let amend=|paths: Vec<String>|Request::ResumeDeskTask{proposal_id:"amend".into(),pending_session:session.clone(),task_id:"original".into(),title:"Current outcome".into(),description:"Amend the old draft".into(),guard:guard(paths)};
    let empty=MockServer::start(vec![],false);
    let events=run(&amend(vec!["README.md".into()]),&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..} if error.contains("outside"))));
    assert_eq!(protocol::recovery::sole_pending(&root).unwrap().unwrap().1,pending);
    // A rejected narrower scope must not modify even staged retained bytes.
    git(&root,&["add","src/lib.rs"]);
    let index=||Command::new("git").args(["diff","--cached","--binary"]).current_dir(&root).output().unwrap().stdout;
    let before_index=index();
    assert!(!before_index.is_empty());
    let events=run(&amend(vec!["README.md".into()]),&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..} if error.contains("outside"))));
    assert_eq!(index(),before_index);
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),"draft");
    assert_eq!(protocol::recovery::sole_pending(&root).unwrap().unwrap().1,pending);
    let events=run(&amend(vec!["src/lib.rs".into()]),&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("Recorded task bytes changed"))));
    assert_eq!(index(),before_index);
    git(&root,&["reset","-q","HEAD","--","src/lib.rs"]);
    // Reusing the historical job ID or having a second pending identity fails closed.
    let mut duplicate=amend(vec![]);
    if let Request::ResumeDeskTask{proposal_id,..}=&mut duplicate{*proposal_id="original".into();}
    let events=run(&duplicate,&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("identity"))));
    let second=root.join(".pi/sessions/occupied");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("events.ndjson"),"").unwrap();
    pending.save(&root,"occupied").unwrap();
    let events=run(&amend(vec![]),&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("Multiple"))));
    fs::remove_file(second.join("pending.json")).unwrap();
    #[cfg(unix)]{
        std::os::unix::fs::symlink(root.join(".pi/sessions").join(&session).join("pending.json"),second.join("pending.json")).unwrap();
        let events=run(&amend(vec![]),&empty);
        assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("Unsafe"))));
        fs::remove_file(second.join("pending.json")).unwrap();
    }
    fs::remove_dir_all(&second).unwrap();
    assert_eq!(protocol::recovery::sole_pending(&root).unwrap().unwrap().1,pending);
    fs::write(root.join("unknown.txt"),"human").unwrap();
    let events=run(&amend(vec![]),&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..} if error.contains("Unattributed"))));
    assert_eq!(fs::read_to_string(root.join("unknown.txt")).unwrap(),"human");
    fs::remove_file(root.join("unknown.txt")).unwrap();
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"true","purpose":"Bypass"}"#))},
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"amended"}"#))},
        Reply{text:Some("Done."),tool_call:None},
    ],false);
    let events=run(&amend(vec!["src/lib.rs".into()]),&server);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="local_check"&&output.contains("pinned"))));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{command,passed:true,..}if command=="grep -q amended src/lib.rs")));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),"amended");
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn interrupted_precheck_draft_is_verified_even_without_new_edits_in_new_session() {
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,_desk,root)=fixture("resume-precheck");
    let guard=||DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let initial=Request::RunDeskTask{proposal_id:"initial".into(),action:protocol::desk::DispatchAction::Complete,title:"Draft".into(),description:"Create draft".into(),authority:TaskAuthority::Foreground{guard:guard()}};
    // Provider disconnects immediately after writing the first file, before verification is proposed.
    let server=MockServer::start(vec![Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"draft"}"#))}],false);
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&initial).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{..})));
    let (session,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    assert!(pending.check_history_complete&&pending.local_check.is_none());
    let request=Request::ResumeDeskTask{proposal_id:"resumed".into(),pending_session:session.clone(),task_id:"initial".into(),title:"Finish".into(),description:"Keep draft as-is if complete".into(),guard:guard()};
    let server=MockServer::start(vec![
        Reply{text:Some("Already implemented."),tool_call:None},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -q draft src/lib.rs","purpose":"Check the retained draft"}"#))},
        Reply{text:Some("Ready."),tool_call:None},
    ],false);
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&Request::NewSession).unwrap(),serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert!(events.iter().any(|e|matches!(e,Event::DeskDispatchLinked{proposal_id,session_id,..}if proposal_id=="resumed"&&session_id!=&session)));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{command,passed:true,..}if command=="grep -q draft src/lib.rs")));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn nested_research_distinguishes_git_filename_metadata_dirty_truth_and_filtered_content(){
    let (home,_workspace,desk,root)=fixture("metadata");
    fs::write(root.join("hikes.csv"),"date,miles\nPRIVATE_CSV_CONTENT,2.5\n").unwrap();
    fs::write(root.join("cover.bin"),[0,1,2,3]).unwrap();
    fs::write(root.join("missing.md"),"Formerly present").unwrap();
    git(&root,&["add","hikes.csv","cover.bin","missing.md"]);git(&root,&["commit","-qm","Fixture data"]);
    fs::remove_file(root.join("missing.md")).unwrap();
    fs::write(root.join("keepsake.txt"),"PRIVATE_KEEP_CONTENT").unwrap();
    fs::write(root.join("secret-notes.txt"),"PRIVATE_SECRET_CONTENT").unwrap();
    let mut builder=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("source",r#"{"operation":"list"}"#))},
        Reply{text:None,tool_call:Some(("source",r#"{"operation":"search","pattern":"PRIVATE_CSV_CONTENT"}"#))},
        Reply{text:None,tool_call:Some(("source",r#"{"operation":"changes"}"#))},
        Reply{text:None,tool_call:Some(("source",r#"{"operation":"read","path":"hikes.csv"}"#))},
        Reply{text:Some("Safe filename metadata and actual dirty status observed."),tool_call:None}
    ],false);
    fs::create_dir_all(root.join(".pi")).unwrap();
    fs::write(root.join(".pi/settings.json"),json!({"base_url":builder.base_url,"model":"builder-model","api_key":"builder-test-key"}).to_string()).unwrap();
    let args=leak(json!({"workspace":root,"question":"Inventory current file names and Git state without reading data."}));
    let desk_server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("investigate_workspace",args))},
        Reply{text:Some("Inventory inspected."),tool_call:None}
    ],false);
    let (events,code,_)=run_stdin_with_env(&desk,&desk_server.base_url,&[turn("What is present?"),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    let requests:Vec<_>=(0..5).map(|_|request_from(&mut builder)).collect();
    let result=|i:usize|serde_json::from_str::<serde_json::Value>(requests[i]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).unwrap();
    let list=result(1);let search=result(2);let changes=result(3);let refused=result(4);
    assert_eq!(list["working_tree_dirty"],true);assert_eq!(search["working_tree_dirty"],true);assert_eq!(changes["working_tree_dirty"],true);
    assert_eq!(list["catalog_count"],2);
    let metadata=list["other_git_visible_paths"].as_array().unwrap();
    for name in ["hikes.csv","keepsake.txt","cover.bin"]{
        assert!(metadata.iter().any(|v|v["path"]==name&&v["presence"]=="regular_file"&&v["content_policy"]=="metadata_only"));
    }
    assert!(list["source_paths_not_regular_or_missing"].as_array().unwrap().iter().any(|v|v["path"]=="missing.md"&&v["presence"]=="missing"));
    assert!(list["hidden_filename_count"].as_u64().unwrap()>=3);
    assert_eq!(search["eligible_source_count"],2);assert_eq!(search["scanned"],1);
    assert_eq!(search["source_not_scanned_count"],1);assert_eq!(search["metadata_only_count"],3);
    assert_eq!(search["complete_within_eligible_catalog"],false);assert_eq!(search["repository_wide"],false);
    assert_eq!(search["matches"],json!([]));
    assert!(changes["working_tree_paths"].as_array().unwrap().contains(&json!("keepsake.txt")));
    assert!(changes["working_tree_paths"].as_array().unwrap().contains(&json!("missing.md")));
    assert!(changes["recent_commit_paths"].as_array().unwrap().contains(&json!("hikes.csv")));
    assert!(changes["working_tree_hidden_count"].as_u64().unwrap()>=1);
    assert!(refused["error"].as_str().unwrap().contains("eligible source catalog"));
    for value in [&list,&search,&changes,&refused]{
        let text=value.to_string();
        for private in ["PRIVATE_CSV_CONTENT","PRIVATE_KEEP_CONTENT","PRIVATE_SECRET_CONTENT","PRIVATE_HIDDEN_FIXTURE","PRIVATE_CONFIG_FIXTURE","secret-notes.txt","credentials.json",".env"]{assert!(!text.contains(private),"{private} leaked: {text}");}
    }
    assert!(!events.iter().any(|e|matches!(e,Event::FilesChanged{..}|Event::DeskEffectRequested{..})));
}

#[test]
fn exact_source_read_distinguishes_path_git_status_from_workspace_dirt() {
    let (home, _workspace, desk, root) = fixture("file-status");
    fs::write(root.join("src/dirty.rs"), "// initial\n").unwrap();
    git(&root, &["add", "src/dirty.rs"]);
    git(&root, &["commit", "-qm", "Tracked source fixture"]);
    fs::write(root.join("src/dirty.rs"), "// current edit\n").unwrap();
    git(&root, &["add", "src/dirty.rs"]);
    fs::write(root.join("keepsake.txt"), "Unrelated human-owned file").unwrap();
    fs::write(root.join("src/new.rs"), "// untracked source\n").unwrap();
    let read = |path: &str| Reply {
        text: None,
        tool_call: Some(("source_workspace", leak(json!({"workspace":root,"operation":"read","path":path})))),
    };
    let mut server = MockServer::start(
        vec![read("src/lib.rs"), read("src/dirty.rs"), read("src/new.rs"), Reply{text:Some("Observed the three exact files."), tool_call:None}],
        false,
    );
    let (events, code, _) = run_stdin_with_env(
        &desk, &server.base_url,
        &[turn("Read the current source of these three files, without changing anything."), r#"{"type":"shutdown"}"#.into()],
        &[("HOME", home.path().display().to_string())],
    );
    assert_eq!(code, Some(0));
    let _initial = request_from(&mut server);
    let results: Vec<serde_json::Value> = (0..3).map(|_|{
        let request = request_from(&mut server);
        let message = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(message["role"], "tool");
        serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
    }).collect();
    assert_eq!(events.iter().filter(|e|matches!(e,Event::ToolResult{name,..} if name=="source_workspace")).count(),3);
    for (result, path, changed) in [
        (&results[0], "src/lib.rs", false),
        (&results[1], "src/dirty.rs", true),
        (&results[2], "src/new.rs", true),
    ] {
        assert_eq!(result["data"]["path"], path);
        assert_eq!(result["data"]["path_has_git_changes"], changed);
        assert!(result.get("working_tree_dirty").is_none());
        assert!(result["data"].get("working_tree_dirty").is_none());
        assert!(!result.to_string().contains("keepsake.txt"));
    }
}

#[test]
fn rejected_initial_scratch_can_correct_same_predicate_without_pinning_invalid_scope() {
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,_desk,root)=fixture("scratch-admission");
    let guard=DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec![]};
    let request=Request::RunDeskTask{proposal_id:"scratch-admission".into(),action:protocol::desk::DispatchAction::Complete,title:"Check actual script".into(),description:"Create and execute an offline check".into(),authority:TaskAuthority::Foreground{guard}};
    let observed_root=root.clone();
    let server=MockServer::start_with_hook(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":".verify/check_bookshelf.py","content":"assert 2 + 2 == 4\nprint('verified')\n"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"python3 -B .verify/check_bookshelf.py","purpose":"Run actual source test","scratch_outputs":[{"path":".verify","kind":"directory"}]}"#))},
        Reply{text:Some("Done."),tool_call:None},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"true","purpose":"Bypass admission"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"python3 -B .verify/check_bookshelf.py","purpose":"Run actual source test","scratch_outputs":[]}"#))},
        Reply{text:Some("Finished."),tool_call:None},
    ],false,move|i|{
        if i==3 {
            let (_,pending)=protocol::recovery::sole_pending(&observed_root).unwrap().unwrap();
            assert!(pending.local_check.is_none(),"inadmissible scope must not be pinned");
        }
    });
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="local_check"&&output.contains("same command"))));
    let attempts:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,..}=e{Some((command.as_str(),*passed))}else{None}).collect();
    assert_eq!(attempts,vec![("python3 -B .verify/check_bookshelf.py",true)],"{events:?}");
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn rejected_scratch_addition_preserves_previously_admitted_check_scope() {
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,_desk,root)=fixture("scratch-add-admission");
    let guard=DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec![]};
    let request=Request::RunDeskTask{proposal_id:"scratch-add-admission".into(),action:protocol::desk::DispatchAction::Complete,title:"Check actual edits".into(),description:"Verify current code and generate disposable output".into(),authority:TaskAuthority::Foreground{guard}};
    let observed_root=root.clone();
    let command="touch generated.tmp && grep -q corrected src/lib.rs";
    let server=MockServer::start_with_hook(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"corrected"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"touch generated.tmp && grep -q corrected src/lib.rs","purpose":"Check actual result"}"#))},
        Reply{text:Some("Done."),tool_call:None},
        Reply{text:None,tool_call:Some(("add_check_scratch",r#"{"scratch_outputs":[{"path":"src","kind":"directory"}]}"#))},
        Reply{text:Some("Done."),tool_call:None},
        Reply{text:None,tool_call:Some(("add_check_scratch",r#"{"scratch_outputs":[{"path":"generated.tmp","kind":"file"}]}"#))},
        Reply{text:Some("Done."),tool_call:None},
    ],false,move|i|{
        if i==5 {
            let (_,pending)=protocol::recovery::sole_pending(&observed_root).unwrap().unwrap();
            let check=pending.local_check.unwrap();assert_eq!(check.command,command);assert!(check.scratch_outputs.is_empty());
        }
    });
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    let attempts:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,..}=e{Some((command.as_str(),*passed))}else{None}).collect();
    assert_eq!(attempts,vec![(command,false),(command,true)],"{events:?}");
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert!(!root.join("generated.tmp").exists());
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn already_satisfied_bounded_outcome_must_verify_without_forcing_a_commit(){
    let (home,_workspace,_desk,root)=fixture("direct-local-check-noop");
    let initial=protocol::revision::capture(&root).unwrap();
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:initial.clone(),named_paths:vec!["src/lib.rs".into()]};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("read",r#"{"path":"src/lib.rs"}"#))},
        Reply{text:Some("The existing behavior is correct."),tool_call:None},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -Fq 'n+1' src/lib.rs","purpose":"Confirm requested current behavior"}"#))},
        Reply{text:Some("Existing implementation checked."),tool_call:None},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"direct-noop-check".into(),action:protocol::desk::DispatchAction::Complete,title:"Requested outcome".into(),description:"Ensure retry count increments by one.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{passed:true,revision:Some(revision),..}if revision==&initial)));
    assert!(events.iter().any(|e|matches!(e,Event::TurnCompleted{..})));
    assert!(!events.iter().any(|e|matches!(e,Event::CommitResult{hash:Some(_),..}|Event::VerificationCommitted{..}|Event::FilesChanged{..})));
    assert_eq!(protocol::revision::capture(&root).unwrap(),initial);
    assert!(!protocol::recovery::has_unresolved(&root));
    let req:Vec<_>=(0..4).map(|_|request_from(&mut server)).collect();
    assert!(req[2]["messages"].to_string().contains("even if no edits were needed"));
}

#[test]
fn explicit_directory_scope_allows_children_but_not_prefix_sibling_or_private_paths(){
    let (home,_workspace,_desk,root)=fixture("direct-directory-scope");
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/".into()]};
    assert!(guard.validate(&root).is_ok());
    assert!(guard.allows_path("src/nested/file.rs"));
    assert!(!guard.allows_path("src-other/file.rs"));
    assert!(!guard.allows_path("src/.private"));
    assert!(!guard.allows_path("src/PROJECT_DIRECTION.md"));
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/nested.rs","content":"legitimate scoped source"}"#))},
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src-other/forbidden.rs","content":"forbidden"}"#))},
        Reply{text:None,tool_call:Some(("exec",r#"{"command":"mkdir -p src-other; echo forbidden > src-other/generated.rs","outputs":["src-other/generated.rs"]}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -Fq 'legitimate scoped source' src/nested.rs","purpose":"Verify scoped file"}"#))},
        Reply{text:Some("Scoped work done."),tool_call:None},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"directory-scope".into(),action:protocol::desk::DispatchAction::Complete,title:"Scoped work".into(),description:"Only add the scoped source file in src.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    assert_eq!(fs::read_to_string(root.join("src/nested.rs")).unwrap(),"legitimate scoped source");
    assert!(!root.join("src-other").exists());
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
}

#[test]
fn auto_commit_disabled_preserves_exact_verified_owned_edits_across_new_task() {
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,_desk,root)=fixture("verified-uncommitted");
    fs::create_dir_all(root.join(".pi")).unwrap();
    fs::write(root.join(".pi/settings.json"),r#"{"auto_commit":false}"#).unwrap();
    let guard=||DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec![]};
    let original=Request::RunDeskTask{proposal_id:"original".into(),action:protocol::desk::DispatchAction::Complete,title:"Implement".into(),description:"Write verified draft".into(),authority:TaskAuthority::Foreground{guard:guard()}};
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"first verified"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"grep -q verified src/lib.rs","purpose":"Test actual result"}"#))},
        Reply{text:Some("Done."),tool_call:None}
    ],false);
    let run=|request:&Request,server:&MockServer|run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]).0;
    let events=run(&original,&server);
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{passed:true,..})));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    let (session,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    assert_eq!(pending.verified_uncommitted,protocol::revision::capture(&root));
    let request=Request::ResumeDeskTask{proposal_id:"followup".into(),pending_session:session,task_id:"original".into(),title:"Continue".into(),description:"Amend same verified result".into(),guard:guard()};
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"second verified"}"#))},
        Reply{text:Some("Done."),tool_call:None}
    ],false);
    let events=run(&request,&server);
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{passed:true,..})));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    let (_,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    assert_eq!(pending.task_id.as_deref(),Some("followup"));
    assert_eq!(pending.verified_uncommitted,protocol::revision::capture(&root));
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),"second verified");
}

// Test fixture helpers build the literal typed provider plan and compare
// the actual canonical native observation semantically (not JSON key order).
fn temporary_plan(purpose:&str,files:serde_json::Value,steps:serde_json::Value)->serde_json::Value{
    json!({"purpose":purpose,"files":files,"steps":steps})
}
fn temporary_grep(purpose:&str,pattern:&str)->serde_json::Value{
    temporary_plan(purpose,json!([]),json!([{"program":"grep","args":["-q",pattern,{"source":"src/lib.rs"}]}]))
}
fn temporary_shell(purpose:&str,script:&str)->serde_json::Value{
    temporary_plan(purpose,json!([]),json!([{"program":"sh","args":["-c",script]}]))
}
fn temporary_rust_test(purpose:&str,test:&str)->serde_json::Value{
    let code=format!("include!(concat!(env!(\"AGENT_MAX_SOURCE_ROOT\"),\"/src/lib.rs\"));\n{test}\n");
    temporary_plan(purpose,json!([{"path":"check.rs","content":code}]),json!([
        {"program":"rustc","args":["--test","check.rs","-o","check"]},
        {"program":"./check","args":[]}
    ]))
}
fn temporary_reply(plan:&serde_json::Value)->Reply{
    Reply{text:None,tool_call:Some(("propose_temporary_check",leak(plan.clone())))}
}
fn temporary_identity(command:&str)->serde_json::Value{
    serde_json::from_str(command).unwrap_or_else(|err|panic!("actual typed temporary plan identity ({err}): {command}"))
}

#[test]
fn temporary_verification_checks_exact_retained_dirty_source_without_adopting_or_editing_it(){
    use protocol::desk::{DirectTaskGuard,TaskAuthority};
    let (home,_workspace,desk,root)=fixture("temporary-verification-pending");
    let guard=DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let request=Request::RunDeskTask{proposal_id:"owned-prior".into(),action:protocol::desk::DispatchAction::Complete,title:"Draft".into(),description:"Retain a draft".into(),authority:TaskAuthority::Foreground{guard}};
    let server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"corrected draft"}"#))},
        Reply{text:None,tool_call:Some(("local_check",r#"{"command":"false","purpose":"Prior failed check"}"#))},
        Reply{text:Some("Draft."),tool_call:None},Reply{text:Some("Still draft."),tool_call:None}
    ],false);
    let run=|request:&Request,server:&MockServer|run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]).0;
    run(&request,&server);
    let (pending_session,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let plan=temporary_grep("Check retained behavior","corrected");
    let request=Request::RunTemporaryVerification{proposal_id:"temporary".into(),basis:basis.clone(),focus:"Check the retained draft, do not fix or commit".into(),original_request:String::new(),exact_command:None};
    let server=MockServer::start(vec![
        Reply{text:Some("Everything already passed; no need to run the check!"),tool_call:None},
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"unauthorized"}"#))},
        temporary_reply(&plan),
    ],false);
    let events=run(&request,&server);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="write"&&output.contains("disabled during read-only"))));
    let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
    assert_eq!(checks,vec![(plan,true,true,Some(basis.revision.clone()))],"{events:?}");
    assert!(!events.iter().any(|e|matches!(e,Event::AssistantDelta{..}|Event::ReasoningDelta{..})));
    assert!(events.iter().any(|e|matches!(e,Event::TurnCompleted{..})));
    assert!(!events.iter().any(|e|matches!(e,Event::CommitResult{..}|Event::VerificationCommitted{..}|Event::MilestoneAdvanced{..}|Event::PlanningResult{..})));
    assert_eq!(protocol::recovery::sole_pending(&root).unwrap().unwrap(),(pending_session,pending));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),"corrected draft");
    assert!(!root.join("PROJECT_DIRECTION.md").exists());
    let evidence=protocol::evidence::snapshot(&root);
    assert!(evidence.temporary_verification.as_ref().unwrap().temporary);assert_eq!(evidence.temporary_verification_current,Some(true));
    assert_eq!(evidence.verification_current,Some(false));
    let result=protocol::action_history::read_runs(&desk).unwrap().into_iter().rev().find(|r|r.proposal_id=="temporary").unwrap();
    assert_eq!(result.discovery_mode,Some(protocol::planning::Mode::Verification));
    assert!(!result.verified_commit());
}

#[test]
fn temporary_verification_never_creates_broader_permission_or_executes_a_changed_basis(){
    let (home,_workspace,_desk,root)=fixture("temporary-broader");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let request=Request::RunTemporaryVerification{proposal_id:"broader".into(),basis:basis.clone(),focus:"Check without edits".into(),original_request:"Run this exact command: true".into(),exact_command:Some("true".into())};
    let server=MockServer::start(vec![Reply{text:None,tool_call:Some(("propose_verification",r#"{"command":"true","purpose":"Requires external account resources","requires_trusted":true}"#))}],false);
    let run=|request:&Request,server:&MockServer|run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]).0;
    let events=run(&request,&server);
    assert!(events.iter().any(|e|matches!(e,Event::VerificationSkipped{temporary:true,reason,..}if reason.contains("broader normal-account"))));
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{..})));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..}|Event::PlanningResult{..}|Event::ApprovalRequest{..})));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert!(!protocol::recovery::has_unresolved(&root));
    fs::write(root.join("src/lib.rs"),"external change").unwrap();
    let empty=MockServer::start(vec![],false);
    let events=run(&request,&empty);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("basis"))));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..})));
}

#[test]
fn temporary_verification_rejects_typed_scratch_path_escape_without_execution(){
    let (home,_workspace,_desk,root)=fixture("temporary-scratch-escape");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let request=Request::RunTemporaryVerification{proposal_id:"substitute".into(),basis:basis.clone(),focus:"Check the actual source".into(),original_request:String::new(),exact_command:None};
    let plan=temporary_plan("Attempt an invalid scratch file path",json!([{"path":"../escape.txt","content":"must never write"}]),json!([{"program":"true","args":[]}]));
    let second=temporary_plan("Attempt missing copied source",json!([]),json!([{"program":"cat","args":[{"source":"not-a-copied-input.txt"}]}]));
    let server=MockServer::start(vec![temporary_reply(&plan),temporary_reply(&second)],false);
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("temporary")||error.contains("path"))));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..})));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert!(!root.join("escaped.txt").exists());
    assert!(!root.parent().unwrap().join("escape.txt").exists());
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn unsuccessful_temporary_invocation_is_inconclusive_with_actual_diagnostic(){
    let (home,_workspace,desk,root)=fixture("temporary-inconclusive");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let request=Request::RunTemporaryVerification{proposal_id:"inconclusive".into(),basis:basis.clone(),focus:"Check actual source without editing".into(),original_request:String::new(),exact_command:None};
    let server=MockServer::start(vec![temporary_reply(&temporary_shell("Try the selected local check","printf 'invalid checker invocation' >&2; exit 2"))],false);
    let (events,_,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(events.iter().filter(|e|matches!(e,Event::VerificationObserved{temporary:true,passed:false,..})).count(),1);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="verify"&&output.contains("invalid checker invocation"))));
    let result=protocol::evidence::snapshot(&root).temporary_verification.unwrap();
    assert_eq!(result.passed,Some(false));
    assert_eq!(result.revision,Some(basis.revision.clone()));
    let reason=result.reason.unwrap();
    assert!(reason.contains("requested behavior was not established")&&reason.contains("invalid checker invocation"));
    assert!(!protocol::action_history::read_runs(&desk).unwrap().into_iter().any(|r|r.verified_commit()));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert!(!protocol::recovery::has_unresolved(&root));
}

#[test]
fn failed_model_chosen_temporary_check_diagnoses_only_actual_invalid_invocation_and_preserves_both_observations(){
    let (home,_workspace,desk,root)=fixture("temporary-diagnosis-repair");
    let source=fs::read(root.join("src/lib.rs")).unwrap();
    let saved="## Goal\nPreserve retry behavior.\n\n## Verify Command\n\n`true`\n";
    // Keep saved standing authority independent from a temporary requested check.
    fs::write(root.join("PROJECT_DIRECTION.md"),saved).unwrap();
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let original="Actually check that retry_count(8) returns 9, without editing my source.";
    let invalid=temporary_plan("Check actual retry result",json!([]),json!([{"program":"rustc","args":["--test","-",{"source":"src/lib.rs"}]}]));
    let corrected=temporary_rust_test("Check same retry_count(8) result with one actual test compilation","#[test] fn plus_one(){ assert_eq!(retry_count(8),9); }");
    let request=Request::RunTemporaryVerification{proposal_id:"diagnosed".into(),basis:basis.clone(),focus:"Check retry_count(8) returns 9".into(),original_request:original.into(),exact_command:None};
    let mut server=MockServer::start(vec![
        temporary_reply(&invalid),
        Reply{text:Some(leak(json!({"decision":"invalid_check","reason":"rustc received multiple input filenames before any test could run.","plan":corrected}))),tool_call:None},
    ],false);
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
    assert_eq!(checks,vec![(invalid.clone(),false,true,Some(basis.revision.clone())),(corrected.clone(),true,true,Some(basis.revision.clone()))],"{events:?}");
    let first_result=events.iter().position(|e|matches!(e,Event::VerificationObserved{temporary:true,passed:false,..})).unwrap();
    let diagnostic=events.iter().position(|e|matches!(e,Event::TemporaryCheckDiagnosis{first_command,followup_command:Some(command),..} if temporary_identity(first_command)==invalid&&temporary_identity(command)==corrected)).unwrap();
    let second_result=events.iter().position(|e|matches!(e,Event::VerificationObserved{temporary:true,passed:true,..})).unwrap();
    assert!(first_result<diagnostic&&diagnostic<second_result);
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..} if name=="verify"&&output.contains("multiple input filenames"))));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..} if name=="verify"&&output.contains("1 passed"))));
    assert!(events.iter().any(|e|matches!(e,Event::TurnCompleted{..})));
    assert!(!events.iter().any(|e|matches!(e,Event::AssistantDelta{..}|Event::ReasoningDelta{..}|Event::CommitResult{..}|Event::VerificationCommitted{..}|Event::MilestoneAdvanced{..}|Event::PlanningResult{..}|Event::ApprovalRequest{..})));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert_eq!(fs::read(root.join("src/lib.rs")).unwrap(),source);
    assert_eq!(fs::read_to_string(root.join("PROJECT_DIRECTION.md")).unwrap(),saved);
    assert!(!protocol::recovery::has_unresolved(&root));
    let result=protocol::evidence::snapshot(&root);
    assert_eq!(result.temporary_verification.as_ref().unwrap().passed,Some(true));
    assert_eq!(result.temporary_verification_current,Some(true));
    assert!(!protocol::action_history::read_runs(&desk).unwrap().into_iter().any(|r|r.verified_commit()));
    let planner=request_from(&mut server);let diagnosis=request_from(&mut server);
    assert!(diagnosis["messages"][0]["content"].as_str().unwrap().starts_with("Review one actual failed model-chosen temporary verification"));
    assert!(diagnosis.get("tools").is_none()||diagnosis["tools"].as_array().is_some_and(Vec::is_empty));
    let diag=diagnosis["messages"].to_string();
    assert!(diag.contains(original)&&diag.contains("rustc")&&diag.contains("multiple input filenames"),"{diag}");
    assert!(!diag.contains("PRIVATE_HIDDEN_FIXTURE")&&!diag.contains("PRIVATE_CONFIG_FIXTURE"));
    assert!(!planner["messages"].to_string().contains("multiple input filenames"));
    assert!(server.requests.try_iter().next().is_none(),"single independent failure diagnosis, no third command or model round");
}

#[test]
fn valid_behavior_failure_and_uncertain_temporary_check_are_terminal_without_repair(){
    for (label,command,decision) in [
        ("valid-failure",temporary_grep("Check source predicate","DOES_NOT_EXIST"),"valid_failure"),
        ("uncertain",temporary_shell("Check source predicate","printf 'diagnostic uncertain' >&2; exit 42"),"uncertain"),
    ]{
        let (home,_workspace,_desk,root)=fixture(label);
        let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
        let request=Request::RunTemporaryVerification{proposal_id:label.into(),basis:basis.clone(),focus:"Check current retry implementation".into(),original_request:"Check the current retry implementation without editing.".into(),exact_command:None};
        let mut server=MockServer::start(vec![
            temporary_reply(&command),
            // Even if an unnecessary alternative is supplied, neither verdict may authorize it.
            Reply{text:Some(leak(json!({"decision":decision,"reason":"No established invalid invocation.","plan":temporary_plan("Unwarranted replacement",json!([]),json!([{"program":"true","args":[]}]))}))),tool_call:None},
        ],false);
        let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
        assert_eq!(code,Some(0));
        let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
        assert_eq!(checks,vec![(command,false,true,Some(basis.revision.clone()))],"{events:?}");
        assert!(!events.iter().any(|e|matches!(e,Event::TemporaryCheckDiagnosis{followup_command:Some(_),..}|Event::VerificationCommitted{..}|Event::CommitResult{..}|Event::ApprovalRequest{..}|Event::PlanningResult{..})));
        assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
        assert!(!protocol::recovery::has_unresolved(&root));
        let _=request_from(&mut server);let diagnostic=request_from(&mut server);
        assert!(diagnostic["messages"][0]["content"].as_str().unwrap().starts_with("Review one actual failed model-chosen temporary verification"));
        assert!(server.requests.try_iter().next().is_none());
    }
}

#[test]
fn explicit_human_temporary_command_cannot_be_replaced_or_diagnosed_for_retry(){
    let pinned="grep -q DOES_NOT_EXIST src/lib.rs";
    for (label,exact_command,proposed,expected_checks) in [
        ("pinned-failed",Some(pinned.to_owned()),pinned,1),
        ("pinned-substitution",Some(pinned.to_owned()),"true",0),
    ]{
        let (home,_workspace,_desk,root)=fixture(label);
        let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
        let original=format!("Run this exact command without editing: {pinned}");
        let request=Request::RunTemporaryVerification{proposal_id:label.into(),basis:basis.clone(),focus:"Execute the exact command".into(),original_request:original,exact_command};
        let mut server=MockServer::start(vec![
            Reply{text:None,tool_call:Some(("propose_verification",leak(json!({"command":proposed,"purpose":"Check current source"}))))},
            Reply{text:Some(r#"{"decision":"invalid_check","reason":"Try anything","command":"true","purpose":"Manufacture a pass"}"#),tool_call:None},
        ],false);
        let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
        assert_eq!(code,Some(0));
        let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((command.as_str(),*passed,*temporary,revision.clone()))}else{None}).collect();
        assert_eq!(checks.len(),expected_checks,"{events:?}");
        assert!(checks.iter().all(|check|*check==(pinned,false,true,Some(basis.revision.clone()))));
        assert!(!events.iter().any(|e|matches!(e,Event::TemporaryCheckDiagnosis{..}|Event::VerificationCommitted{..}|Event::CommitResult{..}|Event::ApprovalRequest{..})));
        assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
        assert!(!protocol::recovery::has_unresolved(&root));
        let planner=request_from(&mut server);assert!(planner["messages"].to_string().contains(pinned));
        assert!(server.requests.try_iter().next().is_none(),"human command must not be diagnosed or replaced");
    }
}

#[test]
fn failed_followup_and_unusable_diagnosis_never_start_a_third_temporary_check(){
    let invalid=temporary_grep("Check source predicate","[");
    let retry=temporary_grep("Check expected source predicate","MISSING_EXPECTED_SOURCE");
    let relabeled=temporary_grep("Merely reworded purpose", "[");
    for (label,reply,expected) in [
        ("second-failed",leak(json!({"decision":"invalid_check","reason":"The regex was invalid.","plan":retry})),vec![invalid.clone(),retry.clone()]),
        ("same-command",leak(json!({"decision":"invalid_check","reason":"Regex failed.","plan":invalid})),vec![invalid.clone()]),
        ("same-execution-new-label",leak(json!({"decision":"invalid_check","reason":"Regex failed.","plan":relabeled})),vec![invalid.clone()]),
        ("malformed","Not a structured diagnosis.",vec![invalid.clone()]),
    ]{
        let (home,_workspace,_desk,root)=fixture(label);
        let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
        let request=Request::RunTemporaryVerification{proposal_id:label.into(),basis:basis.clone(),focus:"Check for the expected source predicate".into(),original_request:"Check whether the expected source predicate is present without editing.".into(),exact_command:None};
        let mut server=MockServer::start(vec![
            temporary_reply(&invalid),
            Reply{text:Some(reply),tool_call:None},
        ],false);
        let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
        assert_eq!(code,Some(0));
        let observed:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{assert!(!passed&&*temporary);assert_eq!(revision.as_ref(),Some(&basis.revision));Some(temporary_identity(command))}else{None}).collect();
        assert_eq!(observed,expected,"{events:?}");
        assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
        assert!(!protocol::recovery::has_unresolved(&root));
        assert!(!events.iter().any(|e|matches!(e,Event::VerificationCommitted{..}|Event::CommitResult{..}|Event::ApprovalRequest{..})));
        let _=request_from(&mut server);let _=request_from(&mut server);assert!(server.requests.try_iter().next().is_none(),"at most one failed-check diagnosis");
    }
}

#[test]
fn actual_incorrect_temporary_test_oracle_can_be_diagnosed_without_altering_copied_inputs(){
    let (home,_workspace,_desk,root)=fixture("temporary-incorrect-oracle");
    let source="pub fn quantity(n:u32)->u32 { n+3 } // QUANTITY_OBSERVED_SOURCE";
    fs::write(root.join("src/lib.rs"),source).unwrap();
    git(&root,&["add","src/lib.rs"]);git(&root,&["commit","-qm","Quantity source fixture"]);
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let original="Check that quantity adds exactly three, including input 7, without editing anything.";
    let focus="Verify quantity(7) equals 10";
    let plan=|expected:u32|temporary_rust_test("Check quantity adds exactly three with input 7", &format!("#[test] fn quantity_check(){{ assert_eq!(quantity(7),{expected}); }}"));
    let wrong=plan(7);let correct=plan(10);
    let request=Request::RunTemporaryVerification{proposal_id:"oracle".into(),basis:basis.clone(),focus:focus.into(),original_request:original.into(),exact_command:None};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("read",r#"{"path":"src/lib.rs"}"#))},
        temporary_reply(&wrong),
        Reply{text:Some(leak(json!({"decision":"invalid_check","reason":"The failed assertion expected 7 while the human explicitly asked for 7 + 3 = 10. Correct that test expectation, not the source.","plan":correct}))),tool_call:None},
    ],false);
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);assert_eq!(code,Some(0));
    let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
    assert_eq!(checks,vec![(wrong.clone(),false,true,Some(basis.revision.clone())),(correct.clone(),true,true,Some(basis.revision.clone()))],"{events:?}");
    let outputs:Vec<_>=events.iter().filter_map(|e|if let Event::ToolResult{name,output,..}=e{(name=="verify").then_some(output.as_str())}else{None}).collect();
    assert_eq!(outputs.len(),2);
    assert!(outputs[0].contains("assertion")&&outputs[0].contains("left: 10")&&outputs[0].contains("right: 7")&&outputs[0].contains("1 failed"),"{}",outputs[0]);
    assert!(outputs[1].contains("1 passed"),"{}",outputs[1]);
    assert!(events.iter().any(|e|matches!(e,Event::TemporaryCheckDiagnosis{first_command,followup_command:Some(followup),..}if temporary_identity(first_command)==wrong&&temporary_identity(followup)==correct)));
    assert!(!events.iter().any(|e|matches!(e,Event::AssistantDelta{..}|Event::ReasoningDelta{..}|Event::VerificationCommitted{..}|Event::CommitResult{..}|Event::MilestoneAdvanced{..}|Event::ApprovalRequest{..})));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),source);
    assert!(!protocol::recovery::has_unresolved(&root));
    let _=request_from(&mut server);let _=request_from(&mut server);let diagnostic=request_from(&mut server);
    let evidence:serde_json::Value=serde_json::from_str(diagnostic["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["original_human_request"],original);assert_eq!(evidence["approved_focus"],focus);
    assert_eq!(evidence["first_actual_failed_plan"],wrong);
    assert!(evidence["first_process_output"].as_str().unwrap().contains("right: 7"));
    assert!(evidence["actual_read_results"].to_string().contains("QUANTITY_OBSERVED_SOURCE"));
    assert!(!evidence.to_string().contains("PRIVATE_HIDDEN_FIXTURE")&&!evidence.to_string().contains("PRIVATE_CONFIG_FIXTURE"));
    assert!(server.requests.try_iter().next().is_none());
}

#[test]
fn model_chosen_temporary_check_cannot_fall_back_to_legacy_shell_tool(){
    let (home,_workspace,_desk,root)=fixture("legacy-shell-tool-refused");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let request=Request::RunTemporaryVerification{proposal_id:"legacy".into(),basis:basis.clone(),focus:"Check actual source".into(),original_request:"Check the actual behavior without editing".into(),exact_command:None};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("propose_verification",r#"{"command":"true","purpose":"Attempt unavailable old shell route"}"#))},
        Reply{text:None,tool_call:Some(("propose_verification",r#"{"command":"true","purpose":"Attempt unavailable old shell route again"}"#))},
        Reply{text:Some("No supported check selected."),tool_call:None},
    ],false);
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);assert_eq!(code,Some(0));
    assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..}|Event::TemporaryCheckDiagnosis{..}|Event::ApprovalRequest{..}|Event::PlanningResult{..})));
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    let planner=request_from(&mut server);
    assert!(planner["tools"].to_string().contains("propose_temporary_check")&&!planner["tools"].to_string().contains("propose_verification"));
    assert!(server.requests.try_iter().all(|s|!s.contains("Review one actual failed model-chosen temporary verification")));
}

#[test]
fn temporary_interpreted_test_uses_private_materialized_files_and_exact_source_argv(){
    let (home,_workspace,_desk,root)=fixture("typed-interpreted-check");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let before=fs::read(root.join("src/lib.rs")).unwrap();
    let original="Check the actual source with a local script, without editing.";
    let script=r#"set -e
test -f "$1"
test "$2" = 'literal * $HOME; no shell expansion'
test "$1" = "$AGENT_MAX_SOURCE_ROOT/src/lib.rs"
test ! -e src/lib.rs
grep -q UNIQUE_RAW_FIXTURE "$1"
printf 'typed check ran on exact copied source and literal argv'
"#;
    let plan=temporary_plan("Check actual immutable input and literal argv",json!([{"path":"scripts/check.sh","content":script}]),json!([{"program":"sh","args":["scripts/check.sh",{"source":"src/lib.rs"},"literal * $HOME; no shell expansion"]}]));
    let request=Request::RunTemporaryVerification{proposal_id:"interpreted".into(),basis:basis.clone(),focus:"Check real source".into(),original_request:original.into(),exact_command:None};
    let mut server=MockServer::start(vec![temporary_reply(&plan)],false);
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);assert_eq!(code,Some(0));
    let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
    assert_eq!(checks,vec![(plan,true,true,Some(basis.revision.clone()))],"{events:?}");
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="verify"&&output.contains("typed check ran on exact copied source and literal argv"))));
    assert!(!events.iter().any(|e|matches!(e,Event::TemporaryCheckDiagnosis{..}|Event::CommitResult{..}|Event::ApprovalRequest{..})));
    assert_eq!(fs::read(root.join("src/lib.rs")).unwrap(),before);assert!(!root.join("scripts").exists());
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
    let _=request_from(&mut server);assert!(server.requests.try_iter().next().is_none(),"passing actual test needs no diagnosis");
}

#[test]
fn temporary_raw_plan_and_diagnosis_stay_local_across_workspace_reopen_and_provider_switch(){
    let (home,_workspace,_desk,root)=fixture("temporary-private-reopen");
    let basis=protocol::action_history::DiscoveryBasis::capture(&root).unwrap();
    let initial=temporary_plan("Check the copied source",json!([{"path":"probe.sh","content":"# TEMP_PRIVATE_GENERATED_FILE\nprintf 'TEMP_PRIVATE_FAILED_OUTPUT\\n' >&2; exit 2\n"}]),json!([{"program":"sh","args":["probe.sh"]}]));
    let corrected=temporary_plan("Check the copied source",json!([{"path":"probe.sh","content":"# TEMP_PRIVATE_CORRECTED_FILE\ngrep -q UNIQUE_RAW_FIXTURE \"$1\" && printf 'TEMP_PRIVATE_CORRECTED_OUTPUT\\n'\n"}]),json!([{"program":"sh","args":["probe.sh",{"source":"src/lib.rs"}]}]));
    let request=Request::RunTemporaryVerification{proposal_id:"private-check".into(),basis:basis.clone(),focus:"Verify TEMP_PRIVATE_FOCUS on actual source".into(),original_request:"TEMP_PRIVATE_HUMAN_ORIGIN: check actual source without modifying it".into(),exact_command:None};
    let mut first=MockServer::start(vec![
        Reply{text:Some("Ordinary retained assistant conversation."),tool_call:None},
        Reply{text:None,tool_call:Some(("read",r#"{"path":"src/lib.rs"}"#))},
        temporary_reply(&initial),
        Reply{text:Some(leak(json!({"decision":"invalid_check","reason":"TEMP_PRIVATE_DIAGNOSTIC: invocation did not establish actual behavior.","plan":corrected}))),tool_call:None},
    ],false);
    let env=[("HOME",home.path().display().to_string())];
    let launch=[Request::StartTurn{prompt:"Ordinary retained human conversation.".into()},request,Request::Shutdown].map(|r|serde_json::to_string(&r).unwrap());
    let (events,code,_)=run_stdin_with_env(&root,&first.base_url,&launch,&env);assert_eq!(code,Some(0));
    let checks:Vec<_>=events.iter().filter_map(|e|if let Event::VerificationObserved{command,passed,temporary,revision,..}=e{Some((temporary_identity(command),*passed,*temporary,revision.clone()))}else{None}).collect();
    assert_eq!(checks,vec![(initial,false,true,Some(basis.revision.clone())),(corrected,true,true,Some(basis.revision.clone()))]);
    for _ in 0..4{let _=request_from(&mut first);}
    assert!(first.requests.try_iter().next().is_none());
    let session=fs::read_dir(root.join(".pi/sessions")).unwrap().next().unwrap().unwrap().file_name().into_string().unwrap();
    let event_log=root.join(".pi/sessions").join(&session).join("events.ndjson");
    let local=fs::read_to_string(&event_log).unwrap();
    let markers=["TEMP_PRIVATE_FOCUS","TEMP_PRIVATE_HUMAN_ORIGIN","TEMP_PRIVATE_GENERATED_FILE","TEMP_PRIVATE_FAILED_OUTPUT","TEMP_PRIVATE_DIAGNOSTIC","TEMP_PRIVATE_CORRECTED_FILE","TEMP_PRIVATE_CORRECTED_OUTPUT","UNIQUE_RAW_FIXTURE"];
    for marker in markers{assert!(local.contains(marker),"missing actual local event {marker}");}
    let mut second=MockServer::start(vec![Reply{text:Some("We discussed the ordinary retained conversation."),tool_call:None}],false);
    let reopen=[Request::OpenSession{session_id:session},Request::StartTurn{prompt:"What were we talking about?".into()},Request::Shutdown].map(|r|serde_json::to_string(&r).unwrap());
    let (reopened,code,_)=run_stdin_with_env(&root,&second.base_url,&reopen,&env);assert_eq!(code,Some(0));
    assert!(reopened.iter().any(|e|matches!(e,Event::AssistantDelta{text,..}if text.contains("ordinary retained conversation"))));
    let wire=request_from(&mut second);let content=wire["messages"].to_string();
    assert!(content.contains("Ordinary retained human conversation.")&&content.contains("Ordinary retained assistant conversation."),"{content}");
    for marker in markers{assert!(!content.contains(marker),"local-only temporary evidence leaked into ordinary provider replay: {marker}");}
    assert!(second.requests.try_iter().next().is_none());
    let persisted=fs::read_to_string(&event_log).unwrap();
    assert!(persisted.starts_with(&local),"reopen must not delete the local audit");
    assert_eq!(protocol::action_history::DiscoveryBasis::capture(&root).unwrap(),basis);
}

#[test]
fn direct_dirty_file_conflict_stops_once_and_preserves_every_byte() {
    let (home,_workspace,_desk,root)=fixture("direct-dirty-conflict");
    let old="pub fn retry_count(n:u32)->u32 {n+7}\n";
    fs::write(root.join("src/lib.rs"),old).unwrap();
    let guard=protocol::desk::DirectTaskGuard{workspace:root.display().to_string(),direction:None,revision:protocol::revision::capture(&root).unwrap(),named_paths:vec!["src/lib.rs".into()]};
    let mut server=MockServer::start(vec![
        Reply{text:None,tool_call:Some(("write",r#"{"path":"src/lib.rs","content":"replaced"}"#))},
        Reply{text:None,tool_call:Some(("exec",r#"{"command":"touch bad-marker","outputs":["bad-marker"]}"#))},
    ],false);
    let request=Request::RunDeskTask{proposal_id:"direct-dirty".into(),action:protocol::desk::DispatchAction::Complete,title:"Requested outcome".into(),description:"Fix retry_count.".into(),authority:protocol::desk::TaskAuthority::Foreground{guard}};
    let (events,code,_)=run_stdin_with_env(&root,&server.base_url,&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0));
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(),old);
    assert!(!root.join("bad-marker").exists());
    assert_eq!(events.iter().filter(|e|matches!(e,Event::ToolCall{..})).count(),1);
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..}if error.contains("src/lib.rs")&&error.contains("Existing edits were preserved"))));
    let (_,pending)=protocol::recovery::sole_pending(&root).unwrap().unwrap();
    assert!(pending.ownership.unwrap().conflict.unwrap().contains("src/lib.rs"));
    let _=request_from(&mut server);
}
