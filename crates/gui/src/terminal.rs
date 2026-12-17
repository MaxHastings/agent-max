//! The terminal pane: the rendered screen the agent's shell reports as one
//! `TerminalOutput` batch, painted into its own web view as escaped monospace HTML.
//!
//! The agent folds every PTY read through its own VT model and hands back the rendered
//! rows — the window never sees raw bytes or escape sequences — so painting one batch is
//! exactly showing one string: escape it, put it in a `<pre>`, and the shell's output is
//! monospace text rather than markup. A shell that prints `<script>` shows the text it
//! printed; nothing the terminal types can run in the pane.
//!
//! Like [`crate::markdown`], the pane is painted once and then patched: [`update`] compares
//! the batch against what the pane was last given, so a batch identical to the one already
//! shown asks for nothing (the operator's scroll position and the shell's cursor stay put),
//! a changed batch replaces the screen's contents, and the very first batch loads the whole
//! document. Nothing here touches AppKit, which is what lets the tests drive a live
//! `agent-core` shell without opening a window.

use pulldown_cmark_escape::escape_html;

/// The pane's stylesheet, on the same dark surface `crate::markdown` paints the transcript in:
/// one monospace face for every row, wrapped rather than scrolled sideways so the pane stays
/// single-column, and no margin so a batch of rows sits where the shell put them. The base
/// `#14161a` page and the `#d7dce3` text are the transcript's, so the terminal pane and the
/// pane above it read as one dark window.
const STYLE: &str = concat!(
    "body{font:12px ui-monospace,SFMono-Regular,Menlo,monospace;margin:0;padding:8px;",
    "color:#d7dce3;background:#14161a;}",
    "pre{margin:0;white-space:pre-wrap;word-break:break-word;line-height:1.45;",
    "tab-size:8;}",
);

/// The whole terminal pane document, holding one screen: the first batch of a shell's output
/// loads this, and every later batch patches what [`SCREEN_ID`] holds.
pub fn document(text: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<style>{STYLE}</style>\n</head>\n<body>\n\
         <pre id=\"{SCREEN_ID}\">{}</pre>\n</body>\n</html>\n",
        screen_html(text)
    )
}

/// The element the screen lives in, so a patch can name what it replaces.
pub const SCREEN_ID: &str = "screen";

/// One `TerminalOutput` batch as the pane's screen fragment: the rendered rows with every
/// byte escaped, so shell output — including anything a command echoes back — can never
/// inject markup into the pane. The rows keep their own line breaks in the `<pre>` their
/// document carries.
pub fn screen_html(text: &str) -> String {
    escaped(text)
}

/// Text as escaped HTML.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    escape_html(&mut out, text).expect("writing to a String cannot fail");
    out
}

/// The batch the pane was last given: a pane with no batch has never been painted, and the
/// next one loads the whole document instead of patching nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Painted {
    text: String,
}

impl Painted {
    /// Whether the pane has never been given a batch.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// What the pane must do to show one batch, recording it in `painted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Load the whole document: the pane holds no document of its own yet.
    Load(String),
    /// Replace the screen's contents with this fragment.
    Patch { html: String },
    /// Nothing changed: the pane keeps what it is showing, scroll position included.
    Nothing,
}

/// Decide what the pane must do to show `text`, recording it in `painted`.
///
/// A batch is the whole screen, so there is nothing to diff row by row: an unchanged screen
/// asks for nothing at all, and a changed one replaces the screen outright.
pub fn update(painted: &mut Painted, text: &str) -> Update {
    if painted.is_empty() {
        painted.text = text.to_string();
        return Update::Load(document(text));
    }

    if painted.text == text {
        return Update::Nothing;
    }

    painted.text = text.to_string();
    Update::Patch { html: screen_html(text) }
}

/// The JavaScript one [`Update::Patch`] runs in the pane: replace the screen the document
/// carries with the batch that arrived, and stick to the bottom only when the operator was
/// already there — someone scrolling upward through the shell's output keeps their place.
const PATCH_SCRIPT: &str = r#"function applyScreen(html) {
  var screen = document.getElementById('screen');
  if (!screen) return;
  // Decided before anything is replaced: the pane's own scroll position is the truth.
  var atBottom = window.innerHeight + window.pageYOffset >=
    document.documentElement.scrollHeight - 4;
  screen.innerHTML = html;
  if (atBottom) window.scrollTo(0, document.documentElement.scrollHeight);
}
"#;

/// One [`Update::Patch`] as the JavaScript the pane evaluates.
pub fn patch_script(html: &str) -> String {
    let payload = serde_json::json!({ "html": html });
    let script = format!("{PATCH_SCRIPT}applyScreen({payload});");

    // No `<\/` rewriting is needed here, unlike `markdown::patch_script`: the payload is a
    // screen fragment [`screen_html`] already escaped, so it carries no angle brackets at all
    // and cannot close the script tag the JSON travels inside.
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One batch the agent's shell sends after `printf hi`: the shell's prompt line and the
    /// command's output, oldest row first.
    const BATCH: &str = "printf hi\nhi\n$ ";

    #[test]
    fn one_batch_becomes_one_escaped_fragment() {
        let html = screen_html(BATCH);

        assert!(html.contains("hi"), "the shell's output must be shown: {html}");
        assert!(!html.contains('<'), "a fragment carries text only, never markup: {html}");
    }

    #[test]
    fn a_script_line_arrives_escaped_and_never_runs() {
        let html = screen_html("<script>alert(1)</script>");

        assert!(html.contains("&lt;script&gt;"), "the line must be escaped: {html}");
        assert!(!html.contains("<script>"), "the line must not survive as markup: {html}");
    }

    #[test]
    fn the_first_batch_loads_the_whole_document_and_later_ones_patch_it() {
        let mut painted = Painted::default();

        match update(&mut painted, BATCH) {
            Update::Load(document) => {
                assert!(document.contains("<pre id=\"screen\">"), "the document needs one screen: {document}");
                assert!(document.contains("hi"), "the first batch is shown: {document}");
            }
            other => panic!("the first batch loads the document, got {other:?}"),
        }

        // The same batch again asks for nothing, so the pane keeps its scroll position.
        assert_eq!(update(&mut painted, BATCH), Update::Nothing);

        match update(&mut painted, "printf hi\nhi\n$ whoami\nroot\n$ ") {
            Update::Patch { html } => {
                assert!(html.contains("whoami"), "the patched screen carries the new batch: {html}");
            }
            other => panic!("a changed batch patches the screen, got {other:?}"),
        }
    }

    #[test]
    fn the_patch_script_carries_the_escaped_batch_and_never_markup() {
        let script = patch_script(&screen_html("</script><script>alert(1)</script>"));

        assert!(script.contains("applyScreen("), "the script must call the pane's helper: {script}");
        assert!(script.contains("&lt;/script&gt;"), "the batch travels escaped in the payload: {script}");
        assert!(!script.contains("</script>"), "the payload must not close the script tag: {script}");
    }
}
