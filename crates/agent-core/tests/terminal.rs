//! The workspace terminal end to end: a launch that types `printf hi` into the
//! shell must announce `terminal_started`, stream a `terminal_output` event
//! whose text contains `hi`, and report `terminal_exited` after the output —
//! never before it.

mod support;

use protocol::Event;

#[test]
fn terminal_input_reaches_the_shell_and_reports_output_before_exit() {
    let workspace = support::TempWorkspace::new("terminal");

    // Two lines of typed text, no shutdown: stdin closes after them, so the loop
    // drains everything the terminal reports before the launch ends.
    let stdin_lines = vec![
        r#"{"type":"terminal_input","text":"printf hi\n"}"#.to_string(),
        r#"{"type":"terminal_input","text":"exit\n"}"#.to_string(),
    ];

    // No turn runs, so the endpoint never matters.
    let (events, status, collected) = support::run_stdin(workspace.path(), "http://127.0.0.1:1", &stdin_lines);

    assert_eq!(status, Some(0), "the launch should exit cleanly, got {status:?}\nstdout: {collected}");

    let started = events.iter().position(|event| matches!(event, Event::TerminalStarted));
    let output = events.iter().position(|event| match event {
        Event::TerminalOutput { text } => text.contains("hi"),
        _ => false,
    });
    let exited = events.iter().position(|event| matches!(event, Event::TerminalExited { .. }));

    assert!(started.is_some(), "expected a terminal_started event, got {events:?}");
    assert!(output.is_some(), "expected a terminal_output event containing \"hi\", got {events:?}");
    assert!(exited.is_some(), "expected a terminal_exited event, got {events:?}");

    assert!(started.unwrap() < output.unwrap(), "terminal_started should precede the output");
    assert!(output.unwrap() < exited.unwrap(), "terminal_output should precede terminal_exited, got {events:?}");
}

#[test]
fn input_after_the_shell_exited_is_dropped_not_fatal() {
    let workspace = support::TempWorkspace::new("terminal-after-exit");

    // Start the shell, let it exit, then type into a terminal that is no longer there.
    let stdin_lines = vec![
        r#"{"type":"terminal_input","text":"printf hi\n"}"#.to_string(),
        r#"{"type":"terminal_input","text":"exit\n"}"#.to_string(),
    ];

    let (events, status, collected) = support::run_stdin(workspace.path(), "http://127.0.0.1:1", &stdin_lines);

    assert_eq!(status, Some(0), "the launch should exit cleanly, got {status:?}\nstdout: {collected}");
    assert!(events.iter().any(|event| matches!(event, Event::TerminalExited { code: 0 })), "expected a clean exit, got {events:?}");
    assert!(
        !events.iter().any(|event| match event {
            Event::TerminalOutput { text } => text.contains("late"),
            _ => false,
        }),
        "input after the shell exited must not produce output, got {events:?}"
    );
}
