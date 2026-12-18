mod support;
use protocol::Request;
use support::{request_from, run_stdin_with_env, MockServer, Reply, TempWorkspace, ENV_MODEL};

#[test]
fn discovery_uses_its_own_preset_endpoint_and_execution_stays_on_builder() {
    let work = TempWorkspace::new("routing");
    let home = TempWorkspace::new("presets");
    let reply = Reply { text: Some("ok"), tool_call: None };
    let mut builder = MockServer::start(vec![reply.clone(); 3], false);
    let mut director = MockServer::start(vec![reply; 2], false);
    std::fs::create_dir_all(home.path().join(".pi")).unwrap();
    std::fs::write(home.path().join(".pi/presets.json"), serde_json::json!([{
        "name": "Director", "model":"director-model", "base_url":director.base_url, "api_key":"director-key"
    }]).to_string()).unwrap();
    let discovery = || Request::StartDiscovery { prompt: "Plan".into(), fresh_context: true,mode:protocol::planning::Mode::Work };
    let set = |name: &str| Request::UpdatePreferences {
        api_key: None, auto_commit: Some(false), verify_command: None, director_preset: Some(name.into()),
    };
    let task = Request::RunApprovedTask { title: "Task".into(), description: "Build".into() };
    let run = |requests: Vec<Request>| {
        let mut lines: Vec<_> = requests.iter().map(|r| serde_json::to_string(r).unwrap()).collect();
        lines.push(r#"{"type":"shutdown"}"#.into());
        let (_, code, _) = run_stdin_with_env(work.path(), &builder.base_url, &lines, &[("HOME",home.path().display().to_string())]);
        assert_eq!(code, Some(0));
    };
    run(vec![discovery(), set("Director"), discovery(), task]);
    run(vec![discovery(), set(""), discovery()]);
    for _ in 0..3 { assert_eq!(request_from(&mut builder)["model"], ENV_MODEL); }
    for _ in 0..2 { assert_eq!(request_from(&mut director)["model"], "director-model"); }
}
