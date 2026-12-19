//! The HTML the window's web view pane renders: one transcript document in which
//! assistant text is parsed as markdown, a replaced file's diff is rendered as a tinted
//! single-column review block, every Decision Card the agent asked the operator to answer
//! carries its own buttons, tool rows are collapsible cards, and every other row is escaped
//! plain text.
//!
//! A card's buttons post their choice to the window through the `decision` script-message
//! handler, which answers the agent; once answered, the card shows the choice instead of
//! buttons that could be pressed again.
//! The window loads the shell document — the thread sidebar, this transcript column, and the
//! composer — into its `WKWebView` once, with `loadHTMLString:baseURL:`, so headings, bold
//! text, and fenced code blocks in a reply arrive styled rather than as literal `#`, `**`, and
//! backticks. Markdown is converted here in Rust; the pane carries no JS build tooling and no
//! scripts of its own beyond posting a card's answer and scrolling the newest row into view.
//!
//! Every row sits in `#rows` under a stable id — `r<index>-<kind>` — and [`update`]
//! diffs the transcript against what the pane was last painted with: a later repaint
//! patches only the rows that changed (the streaming assistant row) and appends only
//! the rows that arrived, rather than reloading the document. A pending Decision Card
//! is left untouched, and the pane sticks to the bottom only when it was already there.

use pulldown_cmark::{html, Options, Parser};

use crate::transcript::{Decision, Row};

/// Everything the document carries ahead of the rows: the stylesheet.
fn document_head() -> String {
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<style>{STYLE}</style>\n</head>\n<body>\n"
    )
}

/// The card-button helper the loaded document carries: a Decision Card's buttons post their
/// whole payload to the window's `decision` handler, and the rest of the card is disabled the
/// instant a press lands, so a second press before the next repaint cannot answer the same
/// card twice.
///
/// The window's shell document carries this helper too — its transcript column holds these same
/// rows, whose buttons post the same way — so both documents share one copy of it rather than
/// two that can drift apart.
pub const CARD_SCRIPT: &str = concat!(
    "function decide(button) {\n",
    "  if (button.disabled) return;\n",
    "  var data = button.dataset;\n",
    "  var payload = { kind: data.kind, choice: data.choice };\n",
    "  if (data.turn) payload.turn_id = Number(data.turn);\n",
    "  if (data.call) payload.call_id = data.call;\n",
    "  if (data.title) payload.title = data.title;\n",
    "  if (data.description) payload.description = data.description;\n",
    "  window.webkit.messageHandlers.decision.postMessage(JSON.stringify(payload));\n",
    "  var card = button.closest('.card');\n",
    "  if (card) card.querySelectorAll('button').forEach(function (other) { other.disabled = true; });\n",
    "}\n",
);

/// Everything the document carries after the rows: the card-button helper, and scrolling the
/// newest row into view.
fn document_tail() -> String {
    format!(
        "\n<script>\n{CARD_SCRIPT}window.scrollTo(0, document.body.scrollHeight)\n</script>\n</body>\n</html>\n"
    )
}
/// The pane's stylesheet, in one dark palette: markdown elements get real typography, tool rows
/// collapse into cards — a pip, name, and status header over a monospace body — and every other
/// row gets a quiet line. Pre-wrapping keeps multi-line tool output readable without inserting
/// `<br>` tags.
///
/// Every surface here is dark, matching the dark AppKit appearance the window is launched in
/// (`NSAppearanceNameDarkAqua`), so the pane and the native widgets around it agree on one
/// surface: a base `#14161a` page, raised `#1b1f26` panels, `#232932` fills, `#2b3038` borders,
/// `#d7dce3` text, and `#8b949e` quiet text. `crates/gui/tests/dark_surface.rs` fails if a
/// light-surface colour comes back. The window's shell document carries this stylesheet ahead
/// of its own layout rules, so the transcript's rows are styled exactly as they were in the
/// pane that held nothing but them.
pub const STYLE: &str = concat!(
    "body{font:13px -apple-system,system-ui,sans-serif;margin:8px;color:#d7dce3;background:#14161a;}",
    ".prompt{font-weight:600;margin:10px 0 2px;color:#eef1f5;}",
    ".direction{margin:2px 0;}",
    // The Decision Card: the question, the detail the operator decides on, and either the
    // buttons that answer it or the answer that was recorded.
    ".card{margin:6px 0 10px;border:1px solid #2b3038;border-radius:8px;padding:10px 12px;background:#1b1f26;}",
    ".card-title{font-weight:600;margin:0 0 4px;}",
    ".card-body{margin:0 0 8px;color:#9aa3af;white-space:pre-wrap;word-break:break-word;}",
    ".card-buttons{display:flex;gap:8px;margin:0;}",
    ".card-button{font:12px -apple-system,system-ui,sans-serif;padding:4px 12px;",
        "border-radius:6px;border:1px solid #39414c;background:#232932;color:#d7dce3;cursor:pointer;}",
    ".card-button:hover{background:#2c333d;}",
    ".card-button:disabled{opacity:0.5;cursor:default;}",
    ".card-button[data-choice=accept],.card-button[data-choice=allow]{border-color:#3fb950;",
        "color:#3fb950;font-weight:600;}",
    ".card-answer{margin:0;color:#8b949e;font-size:12px;}",
    ".failure{color:#f85149;margin:2px 0;}",
    ".cancelled{color:#8b949e;margin:2px 0;}",
    // The tool card: a quiet header row — a status pip, the tool name, the status word — over a
    // bordered monospace body, collapsed by default through the pane's own <details> state. The
    // chevron is a ::before that rotates once the card opens, like the Pi-Max timeline's tool rows.
    ".tool-card{margin:2px 0 6px;}",
    ".tool-card>summary{display:flex;align-items:center;gap:6px;cursor:pointer;list-style:none;padding:2px 0;}",
    ".tool-card>summary::-webkit-details-marker{display:none;}",
    ".tool-card>summary::before{content:\"▸\";display:inline-block;width:12px;flex-shrink:0;",
        "color:#8b949e;transition:transform 0.15s ease-out;}",
    ".tool-card[open]>summary::before{transform:rotate(90deg);}",
    ".tool-card-pip{width:6px;height:6px;border-radius:50%;flex-shrink:0;}",
    ".tool-card-pip--running{background:#539bf5;animation:tool-pip-pulse 1.4s ease-in-out infinite;}",
    ".tool-card-pip--done{background:#3fb950;}",
    "@keyframes tool-pip-pulse{0%,100%{opacity:1;}50%{opacity:0.3;}}",
    ".tool-card-name{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:#9aa3af;}",
    ".tool-card-status{color:#8b949e;font-size:12px;flex-shrink:0;}",
    ".tool-card-body{margin:4px 0 0;border:1px solid #2b3038;border-radius:6px;background:#1b1f26;",
        "max-height:400px;overflow-y:auto;}",
    ".tool-card-pre{margin:0;padding:8px 12px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;",
        "font-size:12px;line-height:1.5;white-space:pre-wrap;word-break:break-word;color:#d7dce3;}",
    ".assistant{margin:6px 0 10px;}",
    ".assistant h1,.assistant h2,.assistant h3{margin:10px 0 6px;line-height:1.25;}",
    ".assistant h1{font-size:19px;}.assistant h2{font-size:16px;}.assistant h3{font-size:14px;}",
    ".assistant p{margin:6px 0;}",
    ".assistant code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;",
    "background:#232932;border-radius:4px;padding:1px 4px;}",
    ".assistant pre{background:#1b1f26;border-radius:6px;padding:8px 10px;overflow-x:auto;",
    "white-space:pre;}",
    ".assistant pre code{background:none;padding:0;}",
    ".assistant ul,.assistant ol{margin:6px 0;padding-left:22px;}",
    // The diff review: one column of full-width rows, each tinted by what happened to it,
    // wrapped rather than scrolled sideways so the pane stays single-column.
    ".diff{margin:6px 0 10px;border:1px solid #2b3038;border-radius:6px;overflow:hidden;}",
    ".diff-path{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;",
        "font-weight:600;margin:0;padding:6px 10px;background:#232932;}",
    ".diff-line{display:block;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;",
        "line-height:1.45;white-space:pre-wrap;word-break:break-word;padding:0 10px;min-height:1.45em;}",
    ".diff-add{background:#12261a;color:#3fb950;}",
    ".diff-del{background:#2a1417;color:#f85149;}",
    ".diff-hunk{background:#1c2129;color:#8b949e;}",
    ".diff-label{color:#8b949e;}",
    ".diff-ctx{color:#d7dce3;}",
);

/// The whole transcript as one HTML document, oldest row first: the shell document this crate
/// feeds into, on its own for the tests that describe a document rather than a window.
pub fn transcript_html(rows: &[Row]) -> String {
    format!("{}{}{}", document_head(), rows_fragment(rows), document_tail())
}

/// Every row as the fragment `#rows` holds: one wrapper per row, oldest first, each under the
/// stable id [`update`] patches it by.
///
/// The window's shell document carries this fragment inside its transcript column, so the rows
/// sit in the same container the patch script appends to whether the shell loaded them whole or
/// a later repaint grew them one at a time.
pub fn rows_fragment(rows: &[Row]) -> String {
    let mut body = String::new();

    for (index, row) in rows.iter().enumerate() {
        body.push_str(&row_wrapper(index, row));
        body.push('\n');
    }

    format!("{ROWS_OPEN}{body}</main>")
}

/// Where the rows live in the document: the container the window patches and appends to.
const ROWS_OPEN: &str = "<main id=\"rows\">\n";

/// One row with the stable id the window patches it by.
fn row_wrapper(index: usize, row: &Row) -> String {
    format!("<div class=\"row\" data-row-id=\"{}\">{}</div>", row_id(index, row), row_html(row))
}

/// The stable id of one row: its index in the transcript plus its kind. The transcript is
/// append-only — a row is added at the end and only the last one is ever grown — so an
/// index never renumbers a row the pane has already painted.
pub fn row_id(index: usize, row: &Row) -> String {
    format!("r{index}-{}", row_kind(row))
}

/// The one word a row's id carries beside its index, naming what the row is.
fn row_kind(row: &Row) -> &'static str {
    match row {
        Row::Prompt(_) => "prompt",
        Row::Assistant(_)|Row::DeskAcknowledgment(_) => "assistant",
        Row::Reasoning(_) => "reasoning",
        Row::ToolCall { .. } => "tool-call",
        Row::ToolResult { .. } => "tool-result",
        Row::Diff { .. } => "diff",
        Row::Failure { .. } => "failure",
        Row::Cancelled => "cancelled",
        Row::Approval { .. } => "approval",
        Row::Proposal { .. } => "proposal",
        Row::DeskProposal { .. } => "desk-proposal",
        Row::DeskReaction(_) => "desk-reaction",
        Row::DeskOutcome(_)|Row::DeskJobOutcome{..} => "desk-outcome",
        Row::Direction(_) => "direction",
        Row::Planning{..}=>"planning",
    }
}

/// One transcript row as HTML: assistant text parsed as markdown, tool rows as collapsible
/// cards, and everything else escaped as plain text in its own styled block.
pub fn row_html(row: &Row) -> String {
    match row {
        Row::Assistant(markdown) => format!("<section class=\"assistant\">{}</section>", assistant_html(markdown)),
        Row::DeskAcknowledgment(text)=>format!("<section class=\"assistant\"><p>{}</p></section>",escaped(text)),
        Row::Reasoning(text) => format!("<details class=\"reasoning\"><summary>Thinking</summary><pre>{}</pre></details>", escaped(text)),
        Row::Prompt(prompt) => format!("<p class=\"prompt\">» {}</p>", escaped(prompt)),
        // A call is in flight until its result row arrives below it; the result reports done.
        Row::ToolCall { name, input } => tool_card_html(name, "running", "tool-card-pip--running", input),
        Row::ToolResult { name, output } => tool_card_html(name, "done", "tool-card-pip--done", output),
        Row::Diff { path, diff } => diff_html(path, diff),
        Row::Failure { error } => format!("<p class=\"failure\">turn_failed {}</p>", escaped(error)),
        Row::Cancelled => "<p class=\"cancelled\">turn_cancelled</p>".to_string(),
        Row::Approval { call_id, name, input, decision, .. } => card_html(
            "approval",
            &format!("Allow the {name} tool?"),
            input,
            pending_buttons(decision.is_none(), || {
                format!(
                    "{}{}",
                    card_button("approval", None, Some(call_id), "", "", "allow", "Allow"),
                    card_button("approval", None, Some(call_id), "", "", "deny", "Deny")
                )
            }),
            decision.map(answer_label)
        ),
        Row::Proposal { turn_id, title, description, decision } => card_html(
            "proposal",
            title,
            description,
            pending_buttons(decision.is_none(), || {
                format!(
                    "{}{}",
                    card_button("proposal", Some(*turn_id), None, title, description, "accept", "Accept"),
                    card_button("proposal", Some(*turn_id), None, title, description, "decline", "Decline")
                )
            }),
            decision.map(answer_label)
        ),
        Row::Planning{turn_id,result,decision}=>if let Some((title,description))=result.proposal_text(){row_html(&Row::Proposal{turn_id:*turn_id,title,description,decision:*decision})}else{format!("<p class=\"proposal\">{}</p>",escaped(&format!("{result:?}")))},
        Row::DeskOutcome(text)|Row::DeskJobOutcome{text,..}=>format!("<p class=\"desk-outcome\">{}</p>",escaped(text)),
        Row::DeskReaction(emoji) => format!("<span class=\"desk-reaction\">{}</span>",escaped(emoji)),
        Row::DeskProposal { proposal, outcome, .. } => format!("<p class=\"proposal\">Desk proposal for {}: {}</p>", escaped(proposal.workspace()), escaped(outcome.as_deref().unwrap_or("Pending approval"))),
        Row::Direction(text) => format!("<p class=\"direction\">direction {}</p>", escaped(text)),
    }
}

/// One Decision Card: the question, the detail the operator decides on, and either the
/// buttons that answer it while it is pending or the answer once it is recorded.
fn card_html(class: &str, heading: &str, body: &str, buttons: String, answer: Option<&'static str>) -> String {
    let tail = match answer {
        Some(answer) => format!("<p class=\"card-answer\">{answer}</p>"),
        None => format!("<p class=\"card-buttons\">{buttons}</p>"),
    };

    format!(
        "<section class=\"card {class}\"><p class=\"card-title\">{}</p><p class=\"card-body\">{}</p>{tail}</section>",
        escaped(heading),
        escaped(body)
    )
}

/// The card's buttons while it is pending, and nothing at all once it is answered.
fn pending_buttons(pending: bool, buttons: impl FnOnce() -> String) -> String {
    if pending {
        buttons()
    } else {
        String::new()
    }
}

/// One card button. Its whole payload travels in data attributes — `escaped` quotes them —
/// so the pane's `decide` script can post the choice to the window without building any
/// markup of its own, and the window can pair that answer with the card it came from.
fn card_button(
    kind: &str,
    turn_id: Option<u64>,
    call_id: Option<&str>,
    title: &str,
    description: &str,
    choice: &str,
    label: &str,
) -> String {
    let mut payload = format!(r#" data-kind="{kind}" data-choice="{choice}""#);

    if let Some(turn_id) = turn_id {
        payload.push_str(&format!(r#" data-turn="{turn_id}""#));
    }
    if let Some(call_id) = call_id {
        payload.push_str(&format!(r#" data-call="{}""#, escaped(call_id)));
    }
    if !title.is_empty() {
        payload.push_str(&format!(r#" data-title="{}""#, escaped(title)));
    }
    if !description.is_empty() {
        payload.push_str(&format!(r#" data-description="{}""#, escaped(description)));
    }

    format!("<button class=\"card-button\"{payload} onclick=\"decide(this)\">{label}</button>")
}

/// The one word an answered card shows in place of its buttons.
fn answer_label(decision: Decision) -> &'static str {
    match decision {
        Decision::Accept => "accepted",
        Decision::Decline => "declined",
        Decision::Allow => "allowed",
        Decision::Deny => "denied",
    }
}

/// One tool row as a collapsible card: a header row carrying a status pip, the tool name, and
/// the status word, over a body holding the call's input or the result's output.
///
/// The body starts collapsed — the `<details>` element carries no `open` — and its collapse state
/// is the pane's own DOM state: the append-only transcript never rewrites a tool row, so a
/// repaint leaves the element alone and whatever the operator expanded stays expanded. The text
/// is escaped, so tool input or output can never inject markup into the pane.
fn tool_card_html(name: &str, status: &str, pip_class: &str, body: &str) -> String {
    format!(
        "<details class=\"tool-card\"><summary class=\"tool-card-header\"><span class=\"tool-card-pip {pip_class}\"></span><span class=\"tool-card-name\">{}</span><span class=\"tool-card-status\">{status}</span></summary><div class=\"tool-card-body\"><pre class=\"tool-card-pre\">{}</pre></div></details>",
        escaped(name),
        escaped(body)
    )
}

/// Assistant text as an HTML fragment: markdown headings, emphasis, lists, inline
/// code, and fenced code blocks become real elements instead of literal markers.
pub fn assistant_html(markdown: &str) -> String {
    let parser = Parser::new_ext(markdown, Options::empty());
    let mut fragment = String::new();
    html::push_html(&mut fragment, parser);
    fragment
}

/// One replaced file as a single-column review block: its path as a caption, then one full-width
/// row per diff line, tinted by what happened to it. Every line is escaped, so diff text can
/// never inject markup into the pane.
fn diff_html(path: &str, diff: &str) -> String {
    let mut body = String::new();
    for line in diff.lines() {
        body.push_str(&diff_line_html(line));
    }

    format!("<section class=\"diff\"><p class=\"diff-path\">{}</p>{body}</section>", escaped(path))
}

/// One diff line as one tinted row.
fn diff_line_html(line: &str) -> String {
    format!("<span class=\"diff-line {}\">{}</span>", diff_class(line), escaped(line))
}

/// The tint one diff line gets, from its leading marker. The file labels are matched before the
/// added and removed lines because `---` and `+++` start with those markers too.
fn diff_class(line: &str) -> &'static str {
    if line.starts_with("---") || line.starts_with("+++") {
        "diff-label"
    } else if line.starts_with("@@") {
        "diff-hunk"
    } else if line.starts_with('+') {
        "diff-add"
    } else if line.starts_with('-') {
        "diff-del"
    } else {
        "diff-ctx"
    }
}

/// Every row as plain text, one line each: what the window's rows said before the
/// web view pane existed, kept for the tests that describe the transcript.
pub fn rows_text(rows: &[Row]) -> String {
    rows.iter().map(row_text).collect::<Vec<_>>().join("\n")
}

/// One row as plain text, markdown unparsed. A diff row keeps its own lines, since a diff is
/// only readable line by line.
pub fn row_text(row: &Row) -> String {
    match row {
        Row::Prompt(prompt) => format!("» {prompt}"),
        Row::Assistant(reply)|Row::DeskAcknowledgment(reply) => reply.clone(),
        Row::Reasoning(text) => format!("thinking: {text}"),
        Row::ToolCall { name, input } => format!("tool_call {name} {input}"),
        Row::ToolResult { name, output } => format!("tool_result {name} {output}"),
        Row::Diff { path, diff } => format!("diff {path}\n{}", diff.trim_end()),
        Row::Failure { error } => format!("turn_failed {error}"),
        Row::Cancelled => "turn_cancelled".to_string(),
        Row::Approval { call_id, name, input, decision, .. } => match *decision {
            Some(decision) => format!("approval: {name} {input} — {call_id} ({})", answer_label(decision)),
            None => format!("approval: {name} {input} — {call_id}"),
        },
        Row::Proposal { title, description, decision, .. } => match *decision {
            Some(decision) => format!("proposal: {title} — {description} ({})", answer_label(decision)),
            None => format!("proposal: {title} — {description}"),
        },
        Row::Planning{result,..}=>format!("{result:?}"),
        Row::DeskReaction(emoji) => emoji.clone(),
        Row::DeskOutcome(text)|Row::DeskJobOutcome{text,..}=>text.clone(),
        Row::DeskProposal { proposal, outcome, .. } => format!("Desk proposal for {}: {}", proposal.workspace(), outcome.as_deref().unwrap_or("Pending approval")),
        Row::Direction(text) => format!("direction {text}"),
    }
}

/// Text as escaped HTML, so a reply or tool output cannot inject markup.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark_escape::escape_html(&mut out, text).expect("writing to a String cannot fail");
    out
}

/// One row the pane must paint over or add: the id its wrapper carries, and the HTML the
/// row holds inside that wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDelta {
    pub id: String,
    pub html: String,
}

/// What the pane must do to catch up with the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Patch the loaded document: replace the rows that changed and append the rows that
    /// arrived. Every other row, a pending Decision Card among them, is left alone.
    Patch { appends: Vec<RowDelta>, replacements: Vec<RowDelta> },
    /// Load the whole document instead: the pane holds no document of its own yet, or it
    /// no longer shows the transcript's opening rows because a session switch cleared it.
    Load(String),
}

/// The rows the pane was last painted with, oldest first: each row and the HTML it was
/// given. The window keeps one of these so the next repaint names only what changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Painted {
    rows: Vec<(Row, String)>,
}

impl Painted {
    /// Whether the pane has never been given a transcript.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// Decide what the pane must do to show `rows`, recording what it now shows in `painted`.
///
/// The transcript only grows at the end and only ever rewrites the rows it already had,
/// so this is a prefix comparison: rows the pane painted identically are skipped, a row it
/// painted differently is replaced, and a row past what it painted is appended.
pub fn update(painted: &mut Painted, rows: &[Row]) -> Update {
    // A pane with no document yet, or one showing more rows than the transcript now holds,
    // cannot be patched into shape: the document is loaded again, which is also what
    // scrolls it to the newest row.
    if painted.is_empty() || painted.rows.len() > rows.len() {
        painted.rows = rows.iter().map(|row| (row.clone(), row_html(row))).collect();
        return Update::Load(transcript_html(rows));
    }

    let mut painted_rows = std::mem::take(&mut painted.rows);
    let mut appends = Vec::new();
    let mut replacements = Vec::new();

    for (index, row) in rows.iter().enumerate() {
        // Already painted exactly as it is now: nothing is done to it, so a pending card
        // keeps its buttons and the rows above it keep their height.
        if painted_rows.get(index).is_some_and(|(painted_row, _)| painted_row == row) {
            continue;
        }

        let html = row_html(row);
        let delta = RowDelta { id: row_id(index, row), html: html.clone() };

        match painted_rows.get_mut(index) {
            Some(slot) => {
                *slot = (row.clone(), html);
                replacements.push(delta);
            }
            None => {
                painted_rows.push((row.clone(), html));
                appends.push(delta);
            }
        }
    }

    painted.rows = painted_rows;
    Update::Patch { appends, replacements }
}

/// The JavaScript one [`Update::Patch`] runs in the pane: replace the rows that changed,
/// append the rows that arrived, and scroll to the bottom only when the operator was already
/// there — someone reading upward mid-turn keeps their place.
///
/// The appended row is built here exactly as [`row_wrapper`] builds it in the document, so
/// the id a row is looked up by is the same either way.
///
/// The window scrolls the transcript column it sits in when the shell document carries one —
/// the sidebar and the composer hold their ground while the column scrolls on its own — and
/// falls back to the page itself for a document that is nothing but rows.
const PATCH_SCRIPT: &str = r#"function applyPatch(update) {
  var rows = document.getElementById('rows');
  var column = document.getElementById('transcript');
  // Decided before anything is inserted: the pane's own scroll position is the truth.
  var atBottom = column
    ? column.scrollTop + column.clientHeight >= column.scrollHeight - 4
    : window.innerHeight + window.pageYOffset >= document.documentElement.scrollHeight - 4;
  (update.replacements || []).forEach(function (delta) {
  var row = rows && rows.querySelector('[data-row-id="' + delta.id + '"]');
  if (row) row.innerHTML = delta.html;
  });
  (update.appends || []).forEach(function (delta) {
  if (!rows) return;
  var row = document.createElement('div');
  row.className = 'row';
  row.setAttribute('data-row-id', delta.id);
  row.innerHTML = delta.html;
  rows.appendChild(row);
  });
  if (atBottom) {
    if (column) column.scrollTop = column.scrollHeight;
    else window.scrollTo(0, document.documentElement.scrollHeight);
  }
}
"#;

/// One [`Update::Patch`] as the JavaScript the pane evaluates.
pub fn patch_script(appends: &[RowDelta], replacements: &[RowDelta]) -> String {
    let payload = serde_json::json!({
        "appends": appends.iter().map(delta_json).collect::<Vec<_>>(),
        "replacements": replacements.iter().map(delta_json).collect::<Vec<_>>(),
    });

    let script = format!("{PATCH_SCRIPT}applyPatch({payload});");

    // A row's HTML can carry a `</script>` of its own, and the payload travels inside a
    // script tag, so the closing angle brackets are written the way JSON may: `<\/` parses
    // straight back to `</`.
    script.replace("</", "<\\/")
}

/// One row delta as the JSON the pane's script reads.
fn delta_json(delta: &RowDelta) -> serde_json::Value {
    serde_json::json!({ "id": delta.id, "html": delta.html })
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Event;
    use crate::transcript::Transcript;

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
    /// The diff of one replaced file, in the shape `agent-core` records it.
    const DIFF: &str = concat!(
        "--- a/notes.txt\n",
        "+++ b/notes.txt\n",
        "@@ -1,2 +1,2 @@\n",
        " one\n",
        "-two\n",
        "+CHANGED\n",
    );

    #[test]
    fn a_diff_row_renders_one_column_of_tinted_rows() {
        let rows = [Row::Diff { path: "notes.txt".to_string(), diff: DIFF.to_string() }];

        let document = transcript_html(&rows);

        assert!(document.contains("<section class=\"diff\">"), "the review should be one block: {document}");
        assert!(document.contains("<p class=\"diff-path\">notes.txt</p>"), "the caption should name the file: {document}");
        assert!(
            document.contains("<span class=\"diff-line diff-add\">+CHANGED</span>"),
            "an added line should be tinted: {document}"
        );
        assert!(
            document.contains("<span class=\"diff-line diff-del\">-two</span>"),
            "a removed line should be tinted: {document}"
        );
        assert!(
            document.contains("<span class=\"diff-line diff-hunk\">@@ -1,2 +1,2 @@</span>"),
            "a hunk header should be tinted apart from the lines: {document}"
        );
        assert!(
            document.contains("<span class=\"diff-line diff-label\">--- a/notes.txt</span>"),
            "the file labels must not read as removed lines: {document}"
        );
        assert!(
            document.contains("<span class=\"diff-line diff-ctx\"> one</span>"),
            "unchanged lines should stay context: {document}"
        );
    }

    #[test]
    fn diff_text_is_escaped_and_never_markup() {
        let diff = "-<script>alert(1)</script>\n";
        let rows = [Row::Diff { path: "notes.txt".to_string(), diff: diff.to_string() }];

        let document = transcript_html(&rows);

        assert!(
            document.contains("&lt;script&gt;"),
            "diff text must be escaped, never markup: {document}"
        );
        assert!(!document.contains("<script>alert(1)</script>"), "the diff text may not survive as markup: {document}");
    }

    #[test]
    fn a_diff_row_keeps_its_lines_as_plain_text() {
        let rows = [Row::Diff { path: "notes.txt".to_string(), diff: DIFF.to_string() }];

        assert_eq!(rows_text(&rows), format!("diff notes.txt\n{}", DIFF.trim_end()));
    }

    /// A turn caught mid-stream: the prompt, a pending proposal card, and the assistant
    /// message still growing. Its first paint is what the window has loaded.
    fn streaming_transcript() -> Transcript {
        let mut transcript = Transcript::default();
        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "add a changelog".to_string() });
        transcript.apply(&Event::Proposal {
            turn_id: 1,
            title: "Add changelog".to_string(),
            description: "Write a CHANGELOG.md entry".to_string(),
        });
        transcript.apply(&Event::AssistantDelta { turn_id: 1, text: "Hello".to_string() });
        transcript
    }

    #[test]
    fn a_transcript_that_grew_by_one_delta_replaces_only_that_row() {
        let mut transcript = streaming_transcript();
        let mut painted = Painted::default();

        // The first paint has no document to patch: the window loads the whole thing.
        assert!(matches!(update(&mut painted, transcript.rows()), Update::Load(_)));

        transcript.apply(&Event::AssistantDelta { turn_id: 1, text: ", world".to_string() });

        match update(&mut painted, transcript.rows()) {
            Update::Patch { appends, replacements } => {
                assert!(appends.is_empty(), "a delta grows the row it streams into, never a new one: {appends:?}");
                assert_eq!(replacements.len(), 1, "only the streaming row changed: {replacements:?}");
                assert_eq!(replacements[0].id, "r2-assistant", "the patched row is the streaming one: {replacements:?}");
                assert!(
                    replacements[0].html.contains("Hello, world"),
                    "the patched row carries the grown text: {}", replacements[0].html
                );
                assert!(
                    !replacements.iter().any(|delta| delta.id == "r1-proposal"),
                    "the pending card is not repainted, so its buttons stay: {replacements:?}"
                );
            }
            Update::Load(_) => panic!("a transcript growing by one delta patches, never reloads"),
        }

        // Painting the same transcript again asks the pane for nothing.
        assert_eq!(
            update(&mut painted, transcript.rows()),
            Update::Patch { appends: Vec::new(), replacements: Vec::new() }
        );
    }

    #[test]
    fn a_row_that_arrives_after_the_first_paint_is_appended_alone() {
        let mut transcript = streaming_transcript();
        let mut painted = Painted::default();
        update(&mut painted, transcript.rows());

        transcript.apply(&Event::ToolResult {
            turn_id: 1,
            call_id: "call_read_1".to_string(),
            name: "read".to_string(),
            output: "the manifest".to_string(),
        });

        match update(&mut painted, transcript.rows()) {
            Update::Patch { appends, replacements } => {
                assert!(replacements.is_empty(), "nothing already painted changed: {replacements:?}");
                assert_eq!(appends.len(), 1, "exactly the new row is appended: {appends:?}");
                assert_eq!(appends[0].id, "r3-tool-result", "the appended row is the tool result: {appends:?}");
                assert!(appends[0].html.contains("tool-card"), "the appended row is a tool card: {}", appends[0].html);
                assert!(appends[0].html.contains(">done<"), "the result card reports its status: {}", appends[0].html);
            }
            Update::Load(_) => panic!("a transcript that only grew patches, never reloads"),
        }
    }

    /// The fixture turn's tool pair: the `read` call the agent asked for, then what the tool
    /// returned — the same rows `fixtures/read_turn` records.
    fn tool_pair_rows() -> Vec<Row> {
        vec![
            Row::ToolCall { name: "read".to_string(), input: r#"{"path":"verification-input.txt"}"#.to_string() },
            Row::ToolResult {
                name: "read".to_string(),
                output: "pi verification fixture\nline two: the harness reads then writes\n".to_string(),
            },
        ]
    }

    #[test]
    fn a_tool_call_renders_a_collapsed_card_naming_its_tool_and_status() {
        let rows = tool_pair_rows();
        let document = transcript_html(&rows);

        assert!(document.contains("<details class=\"tool-card\">"), "the call should be a collapsible card: {document}");
        assert!(!document.contains("<details class=\"tool-card\" open"), "a card starts collapsed: {document}");
        assert_eq!(
            row_html(&rows[0]),
            "<details class=\"tool-card\"><summary class=\"tool-card-header\"><span class=\"tool-card-pip tool-card-pip--running\"></span><span class=\"tool-card-name\">read</span><span class=\"tool-card-status\">running</span></summary><div class=\"tool-card-body\"><pre class=\"tool-card-pre\">{&quot;path&quot;:&quot;verification-input.txt&quot;}</pre></div></details>"
        );
        assert!(document.contains("<span class=\"tool-card-name\">read</span>"), "the header must name the tool: {document}");
        assert!(document.contains("<span class=\"tool-card-status\">running</span>"), "the header must show the status: {document}");
        assert!(document.contains("&quot;verification-input.txt&quot;"), "the collapsed body must carry the escaped input: {document}");
    }

    #[test]
    fn a_tool_result_renders_its_output_in_a_collapsed_done_card() {
        let rows = tool_pair_rows();
        let document = transcript_html(&rows);

        assert!(document.contains("<details class=\"tool-card\">"), "the result is a card too: {document}");
        assert!(!document.contains("<details class=\"tool-card\" open"), "a card starts collapsed: {document}");
        assert!(document.contains("tool-card-pip--done"), "the done status carries its own pip: {document}");
        assert!(document.contains("<span class=\"tool-card-status\">done</span>"), "the header must report done: {document}");
        assert!(document.contains("harness reads then writes"), "the collapsed body must carry the output: {document}");
    }

    #[test]
    fn an_expanded_tool_card_survives_a_repaint_that_touches_other_rows() {
        let mut transcript = Transcript::default();
        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "read the file".to_string() });
        transcript.apply(&Event::ToolCall {
            turn_id: 1,
            call_id: "call_read_1".to_string(),
            name: "read".to_string(),
            input: r#"{"path":"verification-input.txt"}"#.to_string(),
        });
        transcript.apply(&Event::ToolResult {
            turn_id: 1,
            call_id: "call_read_1".to_string(),
            name: "read".to_string(),
            output: "the fixture".to_string(),
        });

        let mut painted = Painted::default();
        assert!(matches!(update(&mut painted, transcript.rows()), Update::Load(_)));

        // The operator expanded a card in the pane: the <details> element holds the open state.
        // The next assistant message streams into its own new row, and the repaint must name
        // only that row — the tool cards' elements are never replaced, so their open state
        // survives the repaint.
        transcript.apply(&Event::AssistantDelta { turn_id: 2, text: "done".to_string() });

        match update(&mut painted, transcript.rows()) {
            Update::Patch { appends, replacements } => {
                assert!(replacements.is_empty(), "nothing already painted changed: {replacements:?}");
                assert_eq!(appends.len(), 1, "only the assistant row arrived: {appends:?}");
                assert_eq!(appends[0].id, "r3-assistant", "the appended row is the streaming one: {appends:?}");
                assert!(
                    !replacements.iter().any(|delta| delta.id == "r1-tool-call"),
                    "the expanded call card must not be repainted: {replacements:?}"
                );
                assert!(
                    !replacements.iter().any(|delta| delta.id == "r2-tool-result"),
                    "the expanded result card must not be repainted: {replacements:?}"
                );
            }
            Update::Load(_) => panic!("a transcript that grew patches, never reloads"),
        }

        // Painting the same transcript again asks the pane for nothing at all.
        assert_eq!(
            update(&mut painted, transcript.rows()),
            Update::Patch { appends: Vec::new(), replacements: Vec::new() }
        );
    }

    #[test]
    fn every_row_sits_under_its_stable_id_in_the_loaded_document() {
        let transcript = streaming_transcript();
        let document = transcript_html(transcript.rows());

        assert!(document.contains("<main id=\"rows\">"), "the rows need one container to patch: {document}");
        assert!(document.contains("data-row-id=\"r0-prompt\""), "the prompt row needs its id: {document}");
        assert!(document.contains("data-row-id=\"r1-proposal\""), "the card row needs its id: {document}");
        assert!(document.contains("data-row-id=\"r2-assistant\""), "the streaming row needs its id: {document}");
    }

}
