//! Serves the mock model's markdown script, so `cargo run -p gui` can be checked
//! with a reply whose heading, bold text, and fenced code block must render styled.
//!
//! Run it in one terminal, then in another:
//!
//! ```sh
//! cargo run -p gui --example markdown_server
//! AGENT_MODEL=mock-model cargo run -p gui
//! ```
//!
//! Type any prompt in the window and press Send: the reply comes back as a heading,
//! bold text, and a shaded code block rather than literal `#`, `**`, and backticks.

use std::thread;
use std::time::Duration;

fn main() {
    let server = gui::mock_server::MockServer::start_scripted(gui::mock_server::markdown_script());

    println!("AGENT_BASE_URL={}", server.base_url());
    println!("AGENT_MODEL=mock-model");
    println!("serving the markdown script; press Ctrl+C to stop");

    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}
