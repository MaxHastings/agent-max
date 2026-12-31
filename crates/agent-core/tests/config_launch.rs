//! Provider settings resolution: a launch resolves its endpoint, model, and API key from
//! `.pi/settings.json` under the workspace root, with `AGENT_BASE_URL`/`AGENT_MODEL`/
//! `AGENT_API_KEY` behind every field, and reports what it settled on as one `config` event
//! before the first turn — the endpoint and the model only, never the key. A `SetSettings` request
//! is the operator saving a new endpoint and model: the file is written, resolved again, echoed
//! as a second `config` event, and the turns after it drive that provider.
//!
//! The endpoint under test is the live fixture server, and every launch is also handed an
//! `AGENT_BASE_URL`: either the fixture server's (so a settings file that wins still has a
//! real endpoint to serve) or a decoy nothing listens on (so a launch resolving from the
//! environment instead of the file cannot serve a turn at all).

mod support;

use std::path::{Path, PathBuf};

use protocol::{Event, Request};

use support::{run_requests, run_stdin, ENV_MODEL, FixtureServer, TempWorkspace};

/// The model `.pi/settings.json` names in these tests, unlike the harness's `AGENT_MODEL`.
const SETTINGS_MODEL: &str = "settings-model";

/// The API key `.pi/settings.json` carries: it must never appear on the wire.
const SETTINGS_API_KEY: &str = "settings-key-never-on-the-wire";

/// A base URL nothing listens on, handed to the launch as `AGENT_BASE_URL` so a launch that
/// resolved from the environment instead of the settings file could not reach a provider.
const DECOY_BASE_URL: &str = "http://127.0.0.1:9";

/// The file the checked-in recording asks the agent to read.
const FIXTURE_FILE: &str = "verification-input.txt";

/// A workspace carrying `.pi/settings.json` for the fixture server, turned against it: the
/// launch reports the file's endpoint and model, and the turn is served by that endpoint.
#[test]
fn a_settings_file_names_the_endpoint_and_model_the_launch_reports() {
    let contents = std::fs::read(fixture_source()).expect("failed to read the checked-in verification file");
    let workspace = TempWorkspace::new("config-settings-file");
    let mut server = FixtureServer::start(&fixture_dir());
    write_settings(
        workspace.path(),
        &serde_json::json!({
            "base_url": server.base_url(),
            "model": SETTINGS_MODEL,
            "api_key": SETTINGS_API_KEY,
        }),
    );
    std::fs::write(workspace.path().join(FIXTURE_FILE), &contents).expect("failed to seed the workspace");

    // `AGENT_BASE_URL` is the decoy, so the file has to win for the turn to be served.
    let (events, status, stdout) =
        run_requests(workspace.path(), DECOY_BASE_URL, &[Request::StartTurn { prompt: "read the file".to_string() }]);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events.first(),
        Some(&Event::Config { base_url: server.base_url().to_string(), model: SETTINGS_MODEL.to_string() }),
        "the launch should report the settings file's endpoint and model before any turn, got {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(event, Event::TurnCompleted { turn_id: 1 })),
        "the turn should run against the settings file's endpoint, not the environment's, got {events:?}"
    );
    assert!(
        stdout.lines().next().is_some_and(|line| line.starts_with(r#"{"type":"config""#)),
        "the config report should be the first stdout line, got {stdout:?}"
    );
    assert!(!stdout.contains(SETTINGS_API_KEY), "the API key must never travel on the wire, got {stdout:?}");

    server.stop();
}

/// A workspace with no `.pi/settings.json` falls back wholesale to the environment it was
/// handed, and still reports the endpoint and model it resolved.
#[test]
fn a_workspace_without_a_settings_file_reports_the_environment() {
    let workspace = TempWorkspace::new("config-environment");
    let mut server = FixtureServer::start(&fixture_dir());

    // Stdin carries no requests: the launch reports its settings and exits.
    let (events, status, stdout) = run_stdin(workspace.path(), server.base_url(), &[]);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events,
        [Event::Config { base_url: server.base_url().to_string(), model: ENV_MODEL.to_string() }],
        "with no settings file the launch should report its environment, got {events:?}"
    );

    server.stop();
}

/// A file that leaves a field out has that field answered by the environment, so one field
/// of the file resolves and the other does not in the same launch.
#[test]
fn a_settings_file_missing_a_field_falls_back_to_the_environment_for_that_field() {
    let workspace = TempWorkspace::new("config-partial-file");
    let mut server = FixtureServer::start(&fixture_dir());
    write_settings(workspace.path(), &serde_json::json!({ "base_url": server.base_url() }));

    // The decoy base URL is in the environment, so the reported endpoint can only come from
    // the file while the reported model can only come from the environment.
    let (events, status, stdout) = run_stdin(workspace.path(), DECOY_BASE_URL, &[]);

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        events.first(),
        Some(&Event::Config { base_url: server.base_url().to_string(), model: ENV_MODEL.to_string() }),
        "the file should answer base_url and the environment model, got {events:?}"
    );

    server.stop();
}

/// A workspace carrying no settings yet: the operator saves an endpoint and model, the agent
/// writes `.pi/settings.json`, resolves it again, and echoes the `config` it settled on — and
/// the next turn is served by that endpoint. Nothing here could come from the environment:
/// `AGENT_BASE_URL` is a decoy and `AGENT_MODEL` is the harness model.
#[test]
fn a_set_settings_request_writes_the_file_echoes_the_config_and_drives_the_next_turn() {
    let workspace = TempWorkspace::new("config-set-settings");
    let mut server = FixtureServer::start(&fixture_dir());
    let contents = std::fs::read(fixture_source()).expect("failed to read the checked-in verification file");
    std::fs::write(workspace.path().join(FIXTURE_FILE), &contents).expect("failed to seed the workspace");

    let (events, status, stdout) = run_requests(
        workspace.path(),
        DECOY_BASE_URL,
        &[
            Request::SetSettings { base_url: server.base_url().to_string(), model: SETTINGS_MODEL.to_string() },
            Request::StartTurn { prompt: "read the file".to_string() },
        ],
    );

    assert_eq!(status, Some(0), "agent-core should exit cleanly, got stdout {stdout:?}");
    assert_eq!(
        &events[..2],
        &[
            Event::Config { base_url: DECOY_BASE_URL.to_string(), model: ENV_MODEL.to_string() },
            Event::Config { base_url: server.base_url().to_string(), model: SETTINGS_MODEL.to_string() },
        ],
        "the launch should report the environment first, then the settings just saved, got {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(event, Event::TurnCompleted { turn_id: 1 })),
        "the turn after the save should run against the saved endpoint, got {events:?}"
    );

    let saved = std::fs::read_to_string(workspace.path().join(".pi").join("settings.json"))
        .expect("the save should have written .pi/settings.json");
    let parsed: serde_json::Value = serde_json::from_str(&saved).expect(".pi/settings.json should be JSON");
    assert_eq!(parsed["base_url"].as_str(), Some(server.base_url()), "the endpoint should be saved, got {saved:?}");
    assert_eq!(parsed["model"].as_str(), Some(SETTINGS_MODEL), "the model should be saved, got {saved:?}");
    assert!(!stdout.contains("api_key"), "the API key must never travel on the wire, got {stdout:?}");

    server.stop();
}

/// The checked-in recordings the fixture server serves by default.
fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/read_turn")
}

/// The workspace's checked-in verification file the recordings read.
fn fixture_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../verification-input.txt")
}

/// Write `.pi/settings.json` under `workspace`, creating `.pi/` if it is not there yet.
fn write_settings(workspace: &Path, settings: &serde_json::Value) {
    let dir = workspace.join(".pi");
    std::fs::create_dir_all(&dir).expect("failed to create .pi under the temp workspace");
    std::fs::write(
        dir.join("settings.json"),
        serde_json::to_string_pretty(settings).expect("settings serialization"),
    )
    .expect("failed to write .pi/settings.json");
}

#[test]
fn provider_switch_and_auth_failure_do_not_create_recovery_or_leak_the_old_key() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::process::Command;
    let workspace=TempWorkspace::new("atomic-provider-switch");
    let home=TempWorkspace::new("atomic-provider-home");
    let root=workspace.path();
    for args in [vec!["init","-q"],vec!["-c","user.name=Test","-c","user.email=test@example.invalid","commit","--allow-empty","-qm","baseline"]] {
        assert!(Command::new("git").current_dir(root).args(args).status().unwrap().success());
    }
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();
    let url=format!("http://{}/v1",listener.local_addr().unwrap());
    let response=std::thread::spawn(move || {
        let (mut socket,_)=listener.accept().unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut reader=BufReader::new(&mut socket);
        let mut header=String::new();let mut auth=false;let mut bytes=0;
        loop {
            header.clear();reader.read_line(&mut header).unwrap();
            if header=="\r\n"||header.is_empty(){break;}
            let lower=header.to_ascii_lowercase();
            if lower.starts_with("authorization:"){auth=header.trim_end().ends_with("new-key");}
            if let Some(len)=lower.strip_prefix("content-length:"){bytes=len.trim().parse().unwrap();}
        }
        let mut body=vec![0;bytes];reader.read_exact(&mut body).unwrap();
        let response=r#"{"error":{"message":"test rejection"}}"#;
        write!(socket,"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        auth
    });
    write_settings(root,&serde_json::json!({"base_url":"http://127.0.0.1:9/v1","model":"old","api_key":"old-key","auto_commit":false}));
    std::fs::create_dir_all(home.path().join(".pi")).unwrap();
    std::fs::write(home.path().join(".pi/presets.json"),serde_json::to_vec(&serde_json::json!([{"name":"new","base_url":url,"model":"new","api_key":"new-key"}])).unwrap()).unwrap();
    let requests=[
        Request::ConfigureProvider{base_url:url.clone(),model:"new".into(),api_key:None,auto_commit:None,verify_command:None,director_preset:None},
        Request::RunApprovedTask{title:"One step".into(),description:"Create a small file".into()},
        Request::Shutdown,
    ];
    let lines=requests.iter().map(|r|serde_json::to_string(r).unwrap()).collect::<Vec<_>>();
    let (events,status,stdout)=support::run_stdin_with_env(root,"http://127.0.0.1:9/v1",&lines,&[("HOME",home.path().display().to_string())]);
    assert_eq!(status,Some(0));
    assert!(response.join().unwrap(),"request must authenticate using the selected provider's key, not old provider");
    assert!(events.iter().any(|e|matches!(e,Event::TurnFailed{error,..} if error.contains("401"))));
    assert!(!stdout.contains("old-key")&&!stdout.contains("new-key"));
    assert!(!protocol::recovery::has_unresolved(root),"no tools ran, so no review gate should be created");
    let saved:serde_json::Value=serde_json::from_slice(&std::fs::read(root.join(".pi/settings.json")).unwrap()).unwrap();
    assert_eq!(saved["api_key"],"new-key");
    assert_eq!(saved["auto_commit"],false);
}
