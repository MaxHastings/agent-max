//! End-to-end check of the terminal pane without opening a window: a live `agent-core` shell is
//! fed `printf hi`, a line that prints a `<script>` tag, and `exit`, and every `terminal_output`
//! batch it reports is painted through `gui::terminal` exactly as the window paints it. The pane
//! must end up showing `hi`, must show the script line as escaped text rather than markup, and
//! must see all of it before the shell's exit.

use std::sync::mpsc;
use std::time::Duration;

use gui::{agent, terminal};
use protocol::Event;

/// How long to wait for one agent update before giving up. A stalled agent fails this test
/// within a second rather than hanging the suite.
const TIMEOUT: Duration = Duration::from_secs(3);

/// The lines typed into the shell: one that prints text the pane must show, one that prints a
/// line the pane must show escaped, and the exit that ends the shell.
const TYPED: [&str; 3] = [
    "printf hi\n",
    "printf '<script>alert(1)</script>'\n",
    "exit\n",
];

#[test]
fn the_terminal_pane_shows_the_shells_output_escaped_before_the_shell_exits() {
    let Some(binary) = agent::resolve_binary() else {
        eprintln!("skipping: {}", agent::MISSING_BINARY);
        return;
    };

    let workspace=std::env::temp_dir().join(format!("gui-terminal_pane-{}",std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.toml"),"[workspace]\n").unwrap();
    let (updates, received) = mpsc::channel();
    let agent = agent::start_in(&binary,&workspace,updates).expect("failed to start agent-core");

    for line in TYPED {
        agent.terminal_input(line);
    }

    // The window's own path: each batch is handed to `terminal::update`, so what the pane
    // would show is the HTML collected here.
    let mut painted = terminal::Painted::default();
    let mut pane_html = String::new();
    let mut exited = None;

    while exited.is_none() {
        match received.recv_timeout(TIMEOUT) {
            Ok(agent::Update::Event(Event::TerminalOutput { text })) => match terminal::update(&mut painted, &text) {
                terminal::Update::Load(document) => pane_html.push_str(&document),
                terminal::Update::Patch { html } => pane_html.push_str(&html),
                // Nothing changed: the pane keeps what it shows, and there is nothing to collect.
                terminal::Update::Nothing => {}
            },
            Ok(agent::Update::Event(Event::TerminalExited { code })) => exited = Some(code),
            Ok(agent::Update::Event(event)) => {
                let _ = event;
            }
            Ok(agent::Update::Failed(message)) => panic!("agent reported a failure: {message}"),
            Ok(agent::Update::Exited(status)) => panic!("agent exited before the shell reported its exit: {status}"),
            Err(err) => panic!("timed out waiting for terminal updates: {err}"),
        }
    }

    assert!(pane_html.contains("hi"), "the pane should show what the shell printed: {pane_html}");
    assert!(
        pane_html.contains("&lt;script&gt;"),
        "a line that looks like markup must arrive escaped: {pane_html}"
    );
    assert!(
        !pane_html.contains("<script>alert(1)</script>"),
        "the pane must never carry the shell's output as markup: {pane_html}"
    );
    assert_eq!(exited, Some(0), "the shell should exit cleanly, got {exited:?}");

    // Closing the window means shutdown, and the child must exit cleanly.
    agent.shutdown();
    match received.recv_timeout(TIMEOUT) {
        Ok(agent::Update::Exited(status)) => {
            assert!(status.success(), "agent-core should exit cleanly, got {status}");
        }
        Ok(other) => panic!("expected the agent to exit after shutdown, got {other:?}"),
        Err(err) => panic!("agent did not exit after shutdown: {err}"),
    }
    let _=std::fs::remove_dir_all(workspace);
}
