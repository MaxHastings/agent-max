mod support;
use protocol::Request;
use support::{request_from, run_requests, MockServer, Reply, TempWorkspace, ENV_MODEL};

#[test]
fn discovery_uses_optional_director_and_execution_stays_on_builder() {
    let work = TempWorkspace::new("routing");
    let mut server = MockServer::start(
        vec![
            Reply {
                text: Some("ok"),
                tool_call: None
            };
            5
        ],
        false,
    );
    let discovery = || Request::StartDiscovery {
        prompt: "Plan".into(),
        fresh_context: true,
    };
    let set = |name: &str| Request::UpdatePreferences {
        api_key: None,
        auto_commit: Some(false),
        verify_command: None,
        director_model: Some(name.into()),
    };
    let task = Request::RunApprovedTask {
        title: "Task".into(),
        description: "Build".into(),
    };
    run_requests(
        work.path(),
        &server.base_url,
        &[discovery(), set("director"), discovery(), task],
    );
    // Restart against the persisted settings, then clear the optional slot.
    run_requests(
        work.path(),
        &server.base_url,
        &[discovery(), set(""), discovery()],
    );
    for model in [ENV_MODEL, "director", ENV_MODEL, "director", ENV_MODEL] {
        assert_eq!(request_from(&mut server)["model"], model);
    }
}
