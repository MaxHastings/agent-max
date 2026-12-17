//! Prints the environment the GUI needs to talk to the scripted mock model, so
//! `cargo run -p gui` can be checked without a real endpoint.
//!
//! Run it in one terminal, then in another:
//!
//! ```sh
//! cargo run -p gui --example mock_sse_server
//! AGENT_MODEL=mock-model cargo run -p gui
//! ```

use std::thread;
use std::time::Duration;

fn main() {
    // Every prompt gets the same script: the model proposes a task, then closes
    // the turn, so the window's Accept/Decline dialog appears on each send.
    let server = gui::mock_server::MockServer::start_scripted(vec![
        gui::mock_server::ScriptedReply {
            text: None,
            tool_call: Some((
                "call_propose_1",
                "propose_task",
                r#"{"title":"Add changelog","description":"Write a CHANGELOG.md entry for the release"}"#
            )),
        },
        gui::mock_server::ScriptedReply { text: Some("I proposed the task — accept or decline it in the window."), tool_call: None },
    ]);

    println!("AGENT_BASE_URL={}", server.base_url());
    println!("AGENT_MODEL=mock-model");
    println!("serving the task-proposal script; press Ctrl+C to stop");

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
