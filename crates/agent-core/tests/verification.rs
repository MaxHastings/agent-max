mod support;
use protocol::{Event, Request};
use std::process::Command;
use support::{run_requests, MockServer, Reply, TempWorkspace};

fn verify(repair: bool) {
    let work = TempWorkspace::new("verify");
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
        assert!(
            body.contains("problem") && body.contains("details"),
            "{body}"
        );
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
    assert!(git(&["ls-files", ".pi"]).is_empty());
}

#[test]
fn failed_gate_repairs_in_same_turn() {
    verify(true);
}

#[test]
fn passing_gate_commits_once() {
    verify(false);
}
