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
    let server = gui::mock_server::MockServer::start();

    println!("AGENT_BASE_URL={}", server.base_url());
    println!("AGENT_MODEL=mock-model");
    println!("serving scripted completions; press Ctrl+C to stop");

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
