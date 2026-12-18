mod support;
use protocol::{Event, Request};
use std::process::Command;
use support::{run_requests, MockServer, Reply, TempWorkspace};

fn verify(repair: bool) {
    let work = TempWorkspace::new(if repair {
        "verify-repair"
    } else {
        "verify-pass"
    });
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .args(args)
            .current_dir(work.path())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.org"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(work.path().join("PROJECT_DIRECTION.md"),
        "## Verify Command\ntest -f fixed || { echo problem; echo details >&2; exit 1; }\n## Other\nfalse").unwrap();
    let done = Reply {
        text: Some("Ready"),
        tool_call: None,
    };
    let mut replies = vec![];
    if repair {
        replies.push(done.clone());
    }
    replies.push(Reply {
        text: None,
        tool_call: Some(("write", r#"{"path":"fixed","content":"yes"}"#)),
    });
    replies.push(done);
    let server = MockServer::start(replies, false);
    let (events, _, stderr) = run_requests(
        work.path(),
        &server.base_url,
        &[Request::RunApprovedTask {
            title: "Repair".into(),
            description: "Do the work".into(),
        }],
    );
    let checks: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Event::ToolResult {name, ..} if name == "verify"))
        .collect();
    assert_eq!(
        checks.len(),
        if repair { 2 } else { 1 },
        "{events:?} {stderr}"
    );
    if repair {
        let body = server.requests.try_iter().nth(1).unwrap();
        assert!(body.contains(r"problem\n[stderr]\ndetails"), "{body}");
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::TurnCompleted { .. }))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::CommitResult { hash: Some(_), .. })),
        "{events:?} {stderr}"
    );
    assert_eq!(git(&["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(git(&["show", "HEAD:fixed"]), "yes");
    assert!(events.iter().any(|e|matches!(e,Event::VerificationCommitted{..})));
    assert_eq!(protocol::evidence::snapshot(work.path()).verification_current,Some(true));
    assert!(git(&["ls-files", ".pi"]).is_empty());
    assert!(!checkpoint(work.path()).exists());
}

#[test]
fn failed_gate_repairs_in_same_turn() {
    verify(true);
}

#[test]
fn passing_gate_commits_once() {
    verify(false);
}

#[test]
fn authoritative_failing_gate_overrides_stale_preferences_and_blocks_commit() {
    let work = TempWorkspace::new("verify-block");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(work.path())
        .status()
        .unwrap()
        .success());
    std::fs::write(
        work.path().join("PROJECT_DIRECTION.md"),
        "## Verify Command\necho failed >&2; exit 1",
    )
    .unwrap();
    let server = MockServer::start(
        vec![Reply {
            text: Some("Done"),
            tool_call: None,
        }],
        false,
    );
    let (events, _, _) = run_requests(
        work.path(),
        &server.base_url,
        &[
            Request::UpdatePreferences {
                api_key: None,
                auto_commit: Some(true),
                verify_command: Some("true".into()),
                director_preset: None,
            },
            Request::AcceptProposal {
                title: "Never commit".into(),
                description: "Test".into(),
            },
        ],
    );
    assert!(events.iter().any(|e| matches!(e, Event::ToolResult { name, output, .. } if name == "verify" && output.contains("failed"))));
    assert!(events.iter().any(|e| matches!(e, Event::TurnFailed { .. })));
    let saved = std::fs::read_to_string(checkpoint(work.path())).unwrap();
    assert!(saved.contains("Never commit") && saved.contains("Started verify"));
    assert!(!events
        .iter()
        .any(|e| matches!(e, Event::CommitResult { .. } | Event::TurnCompleted { .. })));
    assert!(!Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(work.path())
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn identical_failed_basis_pauses_despite_different_disposable_paths() {
    let work = TempWorkspace::new("stall");
    assert!(Command::new("git").args(["init","-q"]).current_dir(work.path()).status().unwrap().success());
    std::fs::write(
        work.path().join("PROJECT_DIRECTION.md"),
        r#"## Verify Command
printf '%s\n' "$PWD"; false"#,
    )
    .unwrap();
    let server = MockServer::start(
        vec![
            Reply {
                text: Some("Ready"),
                tool_call: None
            };
            2
        ],
        false,
    );
    let (events, _, _) = run_requests(
        work.path(),
        &server.base_url,
        &[Request::RunApprovedTask {
            title: "test".into(),
            description: "check".into(),
        }],
    );
    let outputs=events.iter().filter_map(|e|match e{Event::ToolResult{name,output,..}if name=="verify"=>Some(output),_=>None}).collect::<Vec<_>>();
    assert_eq!(outputs.len(),2);assert_ne!(outputs[0],outputs[1],"disposable paths should differ");
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..} if error.contains("without observed progress"))),"{events:?}");
}

fn checkpoint(root: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(root.join(".pi/sessions")).unwrap().next().unwrap().unwrap().path().join("pending.json")
}

#[test]
fn executing_task_does_not_advertise_or_emit_nested_proposals() {
    let work=TempWorkspace::new("approved-no-proposals");
    let server=MockServer::start(vec![Reply{text:None,tool_call:Some(("propose_task",r#"{"title":"Another task","description":"Not authorized"}"#))},Reply{text:Some("Finished"),tool_call:None}],false);
    let (events,code,_)=run_requests(work.path(),&server.base_url,&[Request::RunApprovedTask{title:"Task".into(),description:"Keep working".into()}]);
    assert_eq!(code,Some(0));
    assert!(!events.iter().any(|e|matches!(e,Event::Proposal{..}|Event::PlanningResult{..})));
    assert!(events.iter().any(|e|matches!(e,Event::ToolResult{name,output,..}if name=="propose_task"&&output.contains("Task already executing"))));
    let requests:Vec<_>=server.requests.try_iter().collect();assert_eq!(requests.len(),2);
    for raw in requests {let req:serde_json::Value=serde_json::from_str(&raw).unwrap();assert!(req["tools"].as_array().unwrap().iter().all(|s|s["function"]["name"]!="propose_task"));assert!(!req["messages"][0]["content"].as_str().unwrap().contains("propose_task"));}
}

#[test]
fn host_only_verification_advances_only_exact_passing_revision_without_model_or_commit(){
    for (case,command,stale,advance,expect_advanced) in [
        ("pass","true",false,true,true),
        ("fail","false",false,true,false),
        ("side-effect","echo changed > tracked.txt",false,true,false),
        ("stale","true",true,true,false),
        ("verify-only","true",false,false,false),
    ]{
        let work=TempWorkspace::new(case);let home=TempWorkspace::new("verify-home");
        let git=|args:&[&str]|{let r=Command::new("git").args(args).current_dir(work.path()).output().unwrap();assert!(r.status.success(),"{r:?}");String::from_utf8(r.stdout).unwrap()};
        git(&["init","-q"]);git(&["config","user.email","fixture@example.invalid"]);git(&["config","user.name","Fixture"]);
        let document=format!("# Existing prose\n\n## Verify Command\n{command}\n\n## Milestones\n### Milestone 1 (CURRENT): Core\nExit criteria: passes\n");
        std::fs::write(work.path().join("PROJECT_DIRECTION.md"),&document).unwrap();std::fs::write(work.path().join("tracked.txt"),"original").unwrap();
        git(&["add","."]);git(&["commit","-qm","initial"]);
        let basis=protocol::action_history::DiscoveryBasis::capture(work.path()).unwrap();
        if stale{std::fs::write(work.path().join("tracked.txt"),"changed after approval").unwrap();}
        let request=Request::RunVerification{proposal_id:format!("verify-{case}"),basis,advance_after_pass:advance};
        let (events,code,stderr)=support::run_stdin_with_env(work.path(),"http://127.0.0.1:1",&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
        assert_eq!(code,Some(0),"{case}: {stderr}");
        assert_eq!(events.iter().any(|e|matches!(e,Event::MilestoneAdvanced{..})),expect_advanced,"{case}: {events:?}");
        assert!(!events.iter().any(|e|matches!(e,Event::CommitResult{..}|Event::ContextUsage{..})));
        assert_eq!(git(&["rev-list","--count","HEAD"]).trim(),"1");
        let after=std::fs::read_to_string(work.path().join("PROJECT_DIRECTION.md")).unwrap();
        assert_eq!(after,if expect_advanced{protocol::milestones::advance(&document).unwrap()}else{document});
        if stale{assert!(!events.iter().any(|e|matches!(e,Event::VerificationObserved{..})));}
        if case=="side-effect"{assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{revision:None,..})));assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{..})));}
        if case=="verify-only"{assert_eq!(protocol::evidence::snapshot(work.path()).verification_current,Some(true));}
    }
}

#[test]
fn cancelling_host_only_verification_cannot_advance(){
    use std::io::{BufRead,BufReader,Write};
    use std::process::Stdio;
    let work=TempWorkspace::new("cancel-host-verify");let home=TempWorkspace::new("cancel-host-home");
    let git=|args:&[&str]|{assert!(Command::new("git").args(args).current_dir(work.path()).output().unwrap().status.success());};
    git(&["init","-q"]);git(&["config","user.email","fixture@example.invalid"]);git(&["config","user.name","Fixture"]);
    let document="## Verify Command\nsleep 5\n## Milestones\n### Milestone 1 (CURRENT): Core\nExit criteria: passes\n";
    std::fs::write(work.path().join("PROJECT_DIRECTION.md"),document).unwrap();git(&["add","."]);git(&["commit","-qm","initial"]);
    let request=Request::RunVerification{proposal_id:"cancel-fixture".into(),basis:protocol::action_history::DiscoveryBasis::capture(work.path()).unwrap(),advance_after_pass:true};
    let mut child=Command::new(env!("CARGO_BIN_EXE_agent-core")).current_dir(work.path()).env("HOME",home.path()).env("AGENT_BASE_URL","http://127.0.0.1:1").env("AGENT_MODEL","fixture").env("AGENT_API_KEY","test").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input=child.stdin.take().unwrap();let mut output=BufReader::new(child.stdout.take().unwrap());
    let send=|input:&mut std::process::ChildStdin,r:&Request|{writeln!(input,"{}",serde_json::to_string(r).unwrap()).unwrap();input.flush().unwrap();};
    send(&mut input,&request);
    let mut events=vec![];
    loop{let mut line=String::new();assert!(output.read_line(&mut line).unwrap()>0);let event:Event=serde_json::from_str(&line).unwrap();let ready=matches!(event,Event::ToolCall{name:ref n,..}if n=="verify");events.push(event);if ready{break;}}
    send(&mut input,&Request::Cancel{turn_id:1});send(&mut input,&Request::Shutdown);drop(input);
    for line in output.lines(){events.push(serde_json::from_str(&line.unwrap()).unwrap());}
    assert!(child.wait().unwrap().success());
    assert!(events.iter().any(|e|matches!(e,Event::TurnCancelled{turn_id:1})));
    assert!(!events.iter().any(|e|matches!(e,Event::MilestoneAdvanced{..}|Event::CommitResult{..})));
    assert_eq!(std::fs::read_to_string(work.path().join("PROJECT_DIRECTION.md")).unwrap(),document);
}

#[cfg(unix)]
#[test]
fn resume_exact_recovery_reverifies_and_commits_only_owned_files(){
    use std::os::unix::fs::PermissionsExt;
    use protocol::{recovery::{Pending,Ownership},desk::TaskAuthority,action_history::DiscoveryBasis};
    for stale in [false,true]{
        let work=TempWorkspace::new("resume-owned");let home=TempWorkspace::new("resume-home");
        let git=|args:&[&str]|{let r=Command::new("git").args(args).current_dir(work.path()).output().unwrap();assert!(r.status.success(),"{r:?}");String::from_utf8(r.stdout).unwrap().trim().to_owned()};
        git(&["init","-q"]);git(&["config","user.email","fixture@example.invalid"]);git(&["config","user.name","Fixture"]);
        std::fs::write(work.path().join("PROJECT_DIRECTION.md"),"## Verify Command\ntest \"$(cat tracked.txt)\" = owned\n").unwrap();std::fs::write(work.path().join("tracked.txt"),"original").unwrap();git(&["add","."]);git(&["commit","-qm","initial"]);
        std::fs::write(work.path().join("human.txt"),"untouched").unwrap();
        let initial=protocol::revision::capture(work.path()).unwrap();let direction=protocol::direction::snapshot(work.path()).unwrap();
        std::fs::write(work.path().join("tracked.txt"),"owned").unwrap();
        let hash=format!("{}:{:o}",git(&["hash-object","--no-filters","--","tracked.txt"]),std::fs::metadata(work.path().join("tracked.txt")).unwrap().permissions().mode()&0o777);
        std::fs::create_dir_all(work.path().join(".pi/sessions/pending-test")).unwrap();
        Pending{check_history_complete:false,local_check:None,continuation_of:None,verified_uncommitted:None,task_id:Some("original-task".into()),authority:Some(TaskAuthority::Reviewed),direction:Some(direction),title:"Finish retained change".into(),description:"original scope".into(),stage:"Commit blocked".into(),ownership:Some(Ownership{head:initial.head,branch:initial.branch.unwrap(),initial_dirty:["human.txt".into()].into_iter().collect(),initial_staged:Default::default(),owned:[("tracked.txt".into(),hash)].into_iter().collect(),conflict:None})}.save(work.path(),"pending-test").unwrap();
        if stale{std::fs::write(work.path().join("tracked.txt"),"human override").unwrap();}
        let basis=DiscoveryBasis::capture(work.path()).unwrap();let r=Request::ResumeVerifiedTask{proposal_id:"resume".into(),pending_session:"pending-test".into(),task_id:"original-task".into(),basis};
        let (events,code,stderr)=support::run_stdin_with_env(work.path(),"http://127.0.0.1:1",&[serde_json::to_string(&r).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);assert_eq!(code,Some(0),"{stderr}");
        assert_eq!(events.iter().any(|e|matches!(e,Event::CommitResult{hash:Some(_),..})),!stale,"{events:?}");
        assert!(!events.iter().any(|e|matches!(e,Event::ContextUsage{..})));
        assert_eq!(git(&["rev-list","--count","HEAD"]),if stale{"1"}else{"2"});
        assert_eq!(std::fs::read_to_string(work.path().join("human.txt")).unwrap(),"untouched");
        assert_eq!(Pending::load(work.path(),"pending-test").is_some(),stale);
    }
}

#[cfg(target_os="macos")]
#[test]
fn saved_sandboxed_verify_mode_never_runs_with_trusted_external_authority(){
    let work=TempWorkspace::new("verify-confined");let home=TempWorkspace::new("verify-confined-home");let outside=TempWorkspace::new("verify-confined-outside");
    let marker=outside.path().join("must-not-exist");
    let command=format!("touch '{}'",marker.display());
    let document=protocol::task_scope::append_sandboxed_verify("## Goal\nCheck only\n",&command,&[]).unwrap();
    std::fs::write(work.path().join("PROJECT_DIRECTION.md"),&document).unwrap();
    assert!(Command::new("git").args(["init","-q"]).current_dir(work.path()).status().unwrap().success());
    let basis=protocol::action_history::DiscoveryBasis::capture(work.path()).unwrap();
    let request=Request::RunVerification{proposal_id:"confined-check".into(),basis,advance_after_pass:false};
    let (events,code,stderr)=support::run_stdin_with_env(work.path(),"http://127.0.0.1:1",&[serde_json::to_string(&request).unwrap(),r#"{"type":"shutdown"}"#.into()],&[("HOME",home.path().display().to_string())]);
    assert_eq!(code,Some(0),"{stderr}");
    assert!(!marker.exists(),"model-planned check escalated to trusted execution");
    assert!(events.iter().any(|e|matches!(e,Event::VerificationObserved{passed:false,..})));
    assert!(!events.iter().any(|e|matches!(e,Event::MilestoneAdvanced{..}|Event::CommitResult{..})));
    assert_eq!(std::fs::read_to_string(work.path().join("PROJECT_DIRECTION.md")).unwrap(),document);
}
