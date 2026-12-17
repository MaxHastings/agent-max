//! The HTML the window's web view pane renders: one transcript document in which
//! assistant text is parsed as markdown and every other row is escaped plain text.
//!
//! The window injects this document into a `WKWebView` with
//! `loadHTMLString:baseURL:`, so headings, bold text, and fenced code blocks in a
//! reply arrive styled rather than as literal `#`, `**`, and backticks. Markdown is
//! converted here in Rust; the pane carries no JS build tooling and no scripts of
//! its own beyond scrolling the newest row into view.

use pulldown_cmark::{html, Options, Parser};

use crate::transcript::Row;

/// Everything the document carries ahead of the rows: the stylesheet.
fn document_head() -> String {
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<style>{STYLE}</style>\n</head>\n<body>\n"
    )
}

/// Everything the document carries after the rows: scroll the newest row into view.
const DOCUMENT_TAIL: &str =
    "\n<script>window.scrollTo(0, document.body.scrollHeight)</script>\n</body>\n</html>\n";

/// The pane's stylesheet: markdown elements get real typography, the non-assistant
/// rows get a quiet monospace line each, and pre-wrapping keeps multi-line tool
/// output readable without inserting `<br>` tags.
const STYLE: &str = concat!(
    "body{font:13px -apple-system,system-ui,sans-serif;margin:8px;color:#1c1c1e;}",
    ".prompt{font-weight:600;margin:10px 0 2px;}",
    ".config,.direction,.proposal{margin:2px 0;}",
    ".failure{color:#b00020;margin:2px 0;}",
    ".cancelled{color:#6e6e73;margin:2px 0;}",
    ".meta{color:#6e6e73;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;",
    "font-size:12px;white-space:pre-wrap;word-break:break-word;margin:2px 0;}",
    ".assistant{margin:6px 0 10px;}",
    ".assistant h1,.assistant h2,.assistant h3{margin:10px 0 6px;line-height:1.25;}",
    ".assistant h1{font-size:19px;}.assistant h2{font-size:16px;}.assistant h3{font-size:14px;}",
    ".assistant p{margin:6px 0;}",
    ".assistant code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;",
    "background:#f2f2f4;border-radius:4px;padding:1px 4px;}",
    ".assistant pre{background:#f2f2f4;border-radius:6px;padding:8px 10px;overflow-x:auto;",
    "white-space:pre;}",
    ".assistant pre code{background:none;padding:0;}",
    ".assistant ul,.assistant ol{margin:6px 0;padding-left:22px;}",
);

/// The whole transcript as one HTML document, oldest row first.
pub fn transcript_html(rows: &[Row]) -> String {
    let mut body = String::new();

    for row in rows {
        body.push_str(&row_html(row));
        body.push('\n');
    }

    format!("{}{body}{}", document_head(), DOCUMENT_TAIL)
}

/// One transcript row as HTML: assistant text parsed as markdown, everything else
/// escaped as plain text in its own styled block.
pub fn row_html(row: &Row) -> String {
    match row {
        Row::Assistant(markdown) => format!("<section class=\"assistant\">{}</section>", assistant_html(markdown)),
        Row::Prompt(prompt) => format!("<p class=\"prompt\">» {}</p>", escaped(prompt)),
        Row::ToolCall { name, input } => {
            format!("<p class=\"meta\">tool_call {} {}</p>", escaped(name), escaped(input))
        }
        Row::ToolResult { name, output } => {
            format!("<p class=\"meta\">tool_result {} {}</p>", escaped(name), escaped(output))
        }
        Row::Failure { error } => format!("<p class=\"failure\">turn_failed {}</p>", escaped(error)),
        Row::Cancelled => "<p class=\"cancelled\">turn_cancelled</p>".to_string(),
        Row::Proposal { title, description } => format!(
            "<p class=\"proposal\">proposal: {} — {}</p>",
            escaped(title),
            escaped(description)
        ),
        Row::Direction(text) => format!("<p class=\"direction\">direction {}</p>", escaped(text)),
        Row::Config { base_url, model } => {
            format!("<p class=\"config\">config {} {}</p>", escaped(base_url), escaped(model))
        }
    }
}

/// Assistant text as an HTML fragment: markdown headings, emphasis, lists, inline
/// code, and fenced code blocks become real elements instead of literal markers.
pub fn assistant_html(markdown: &str) -> String {
    let parser = Parser::new_ext(markdown, Options::empty());
    let mut fragment = String::new();
    html::push_html(&mut fragment, parser);
    fragment
}

/// Every row as plain text, one line each: what the window's rows said before the
/// web view pane existed, kept for the tests that describe the transcript.
pub fn rows_text(rows: &[Row]) -> String {
    rows.iter().map(row_text).collect::<Vec<_>>().join("\n")
}

/// One row as one line of plain text, markdown unparsed.
pub fn row_text(row: &Row) -> String {
    match row {
        Row::Prompt(prompt) => format!("» {prompt}"),
        Row::Assistant(reply) => reply.clone(),
        Row::ToolCall { name, input } => format!("tool_call {name} {input}"),
        Row::ToolResult { name, output } => format!("tool_result {name} {output}"),
        Row::Failure { error } => format!("turn_failed {error}"),
        Row::Cancelled => "turn_cancelled".to_string(),
        Row::Proposal { title, description } => format!("proposal: {title} — {description}"),
        Row::Direction(text) => format!("direction {text}"),
        Row::Config { base_url, model } => format!("config {base_url} {model}"),
    }
}

/// Text as escaped HTML, so a reply or tool output cannot inject markup.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark_escape::escape_html(&mut out, text).expect("writing to a String cannot fail");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply the mock server sends for the markdown check: a heading, bold text,
    /// and a fenced code block, none of which may survive as literal markers.
    const REPLY: &str = concat!(
        "# Turn complete\n\n",
        "This turn **read the manifest** and wrote a note.\n\n",
        "```rust\nfn main() {\n    println!(\"done\");\n}\n```\n",
    );

    #[test]
    fn a_heading_renders_as_an_element_and_not_a_literal_hash() {
        let html = assistant_html(REPLY);

        assert!(html.contains("<h1>Turn complete</h1>"), "the heading should be an h1: {html}");
        assert!(!html.contains("# Turn complete"), "the literal '#' must be gone: {html}");
    }

    #[test]
    fn bold_text_renders_as_strong_and_not_literal_asterisks() {
        let html = assistant_html(REPLY);

        assert!(html.contains("<strong>read the manifest</strong>"), "bold should be strong: {html}");
        assert!(!html.contains("**"), "the literal '**' must be gone: {html}");
    }

    #[test]
    fn a_fenced_block_renders_as_pre_and_not_literal_backticks() {
        let html = assistant_html(REPLY);

        assert!(html.contains("<pre>"), "the fenced block should be a pre: {html}");
        assert!(html.contains("<code"), "the fenced block should carry code: {html}");
        assert!(!html.contains("```"), "the literal backticks must be gone: {html}");
    }

    #[test]
    fn an_assistant_row_is_markdown_and_other_rows_are_escaped_text() {
        let rows = [
            Row::Prompt("show me the manifest".to_string()),
            Row::Assistant(REPLY.to_string()),
            Row::ToolResult {
                name: "read".to_string(),
                output: "<script>alert(1)</script>".to_string(),
            },
        ];

        let document = transcript_html(&rows);

        assert!(document.contains("<h1>Turn complete</h1>"), "the assistant row should be styled: {document}");
        assert!(document.contains("» show me the manifest"), "the prompt row should be shown: {document}");
        assert!(
            document.contains("&lt;script&gt;"),
            "tool output must be escaped, never markup: {document}"
        );
    }

    #[test]
    fn plain_text_of_every_row_is_kept_for_the_transcript_tests() {
        let rows = [
            Row::Prompt("write a note".to_string()),
            Row::Assistant("done".to_string()),
            Row::Cancelled,
        ];

        assert_eq!(rows_text(&rows), "» write a note\ndone\nturn_cancelled");
    }
}
