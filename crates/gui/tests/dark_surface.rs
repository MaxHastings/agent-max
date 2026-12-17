//! The dark surface, checked on the HTML the window actually loads into its `WKWebView`
//! panes: the transcript document `markdown::transcript_html` emits and the terminal document
//! `terminal::document` emits must carry no light-surface colour, and both must sit on the same
//! dark base surface. The native widgets around them are dark because `src/main.rs` forces the
//! app's appearance to `NSAppearanceNameDarkAqua`, so a light value surviving in either pane is
//! a light panel floating in dark chrome.

use gui::{markdown, terminal, transcript::Row};

/// Every light-surface colour the panes were painted in before dark mode: the near-white page
/// and panel fills, the light greys of borders and captions, and the pale diff tints. Colours in
/// these documents are written as hex, so hex is what is scanned — `white-space` and friends would
/// otherwise read as the named colour `white`.
const LIGHT_SURFACES: &[&str] = &[
    "#ffffff",
    "#fff",
    "#fafafa",
    "#f7f7f8",
    "#f2f2f4",
    "#f0f0f0",
    "#f5f5f7",
    "#e3e3e6",
    "#d2d2d6",
    "#e6f4ea",
    "#fce8e6",
];

/// The one dark page surface both panes share, and the text colour on it.
const DARK_PAGE: &str = "background:#14161a";
const DARK_TEXT: &str = "color:#d7dce3";

/// A transcript holding one row of every kind, so the document exercises the whole stylesheet:
/// the markdown body with its inline and fenced code, the diff review, both Decision Cards, and
/// the quiet rows.
fn every_row_kind() -> Vec<Row> {
    vec![
        Row::Prompt("add a changelog".to_string()),
        Row::Direction("keep the harness fast".to_string()),
        Row::Config {
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            model: "strata-local".to_string(),
        },
        Row::ToolCall {
            name: "write".to_string(),
            input: r#"{"path":"CHANGELOG.md"}"#.to_string(),
        },
        Row::ToolResult { name: "write".to_string(), output: "wrote 16 bytes".to_string() },
        Row::Diff {
            path: "notes.txt".to_string(),
            diff: "--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+CHANGED\n".to_string(),
        },
        Row::Approval {
            turn_id: 1,
            call_id: "call_write_1".to_string(),
            name: "write".to_string(),
            input: r#"{"path":"CHANGELOG.md"}"#.to_string(),
            decision: None,
        },
        Row::Proposal {
            turn_id: 1,
            title: "Add changelog".to_string(),
            description: "Write a CHANGELOG.md entry".to_string(),
            decision: None,
        },
        Row::Assistant(
            "Added the entry.\n\nRun `cargo test` to check it.\n\n```rust\nfn main() {\n    println!(\"done\");\n}\n```"
                .to_string(),
        ),
        Row::Failure { error: "endpoint returned status 500".to_string() },
        Row::Cancelled,
    ]
}

/// Fail on any light-surface colour the document still carries.
fn assert_no_light_surface(html: &str, label: &str) {
    let lowered = html.to_lowercase();

    for light in LIGHT_SURFACES {
        assert!(
            !lowered.contains(light),
            "{label} still carries the light surface {light} in a dark window"
        );
    }
}

#[test]
fn the_transcript_document_is_dark() {
    let document = markdown::transcript_html(&every_row_kind());

    assert_no_light_surface(&document, "the transcript document");

    assert!(document.contains(DARK_PAGE), "the transcript pane needs the dark page surface: {document}");
    assert!(document.contains(DARK_TEXT), "the transcript pane needs light text on it: {document}");
}

#[test]
fn the_terminal_document_is_dark() {
    let document = terminal::document("printf hi\nhi\n$ ");

    assert_no_light_surface(&document, "the terminal document");

    assert!(document.contains(DARK_PAGE), "the terminal pane needs the dark page surface: {document}");
    assert!(document.contains(DARK_TEXT), "the terminal pane needs light text on it: {document}");
}

#[test]
fn both_panes_share_one_dark_base_surface() {
    let transcript = markdown::transcript_html(&every_row_kind());
    let terminal = terminal::document("printf hi\nhi\n$ ");

    assert!(
        transcript.contains(DARK_PAGE),
        "the transcript pane sits on the shared dark surface: {transcript}"
    );
    assert!(
        terminal.contains(DARK_PAGE),
        "the terminal pane sits on the same dark surface, so the two panes read as one window"
    );
}

#[test]
fn the_decision_card_and_diff_tints_are_dark_surfaces() {
    let document = markdown::transcript_html(&every_row_kind());

    // The card panel, its buttons, the raised code blocks, and the diff tints: each one was a
    // near-white fill before dark mode.
    for dark_surface in ["background:#1b1f26", "background:#232932", "background:#12261a", "background:#2a1417", "background:#1c2129"] {
        assert!(document.contains(dark_surface), "the {dark_surface} surface is missing: {document}");
    }

    // The card is still a card: the darkening changed its colours, not its markup.
    assert!(document.contains("<section class=\"card proposal\">"), "the proposal card is still a card: {document}");
    assert!(document.contains("data-choice=\"accept\""), "the card still carries its buttons: {document}");
}
