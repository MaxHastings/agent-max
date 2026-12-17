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
    // Every turn gets the same script: a fix is proposed, the turn closes, then the
    // accepted turn writes it and closes. Press Maintain in the window and accept the
    // dialog to see the fix land on the FilesChanged status line.
    let server = gui::mock_server::MockServer::start_scripted(vec![
        // The review turn: propose the fix it found.
        gui::mock_server::ScriptedReply {
            text: None,
            tool_call: Some((
                "call_propose_1",
                "propose_task",
                r#"{"title":"Fix the off-by-one in total","description":"Rewrite total.py so sum() covers every value"}"#
            )),
        },
        gui::mock_server::ScriptedReply { text: Some("I proposed a fix — accept or decline it in the window."), tool_call: None },
        // The accepted turn: apply the fix, so its files reach the status line.
        gui::mock_server::ScriptedReply {
            text: None,
            tool_call: Some((
                "call_fix_1",
                "write",
                r#"{"path":"total.py","content":"def total(values):\n    return sum(values)\n"}"#
            )),
        },
        gui::mock_server::ScriptedReply { text: Some("Applied the fix."), tool_call: None },
    ]);

    println!("AGENT_BASE_URL={}", server.base_url());
    println!("AGENT_MODEL=mock-model");
    println!("serving the maintain-flow script; press Ctrl+C to stop");

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
