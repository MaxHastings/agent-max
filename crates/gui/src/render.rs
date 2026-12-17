//! Transcript row rendering: Markdown, paired tool cards, automatic Activity Groups,
//! live single-line Thinking ticker, inline turn duration dividers, and Decision Card
//! deduplication.

use std::collections::HashMap;
use pulldown_cmark::{html as md_html, Options as MdOptions, Parser as MdParser};
use serde_json::{json, Value};

use crate::transcript;

/// Render transcript rows, pairing adjacent `ToolCall` + `ToolResult` with the same tool name
/// and collapsing consecutive bursts of 2+ tool/thinking steps into one compact Activity Group card.
///
/// When `active_decision_row` names the assistant row currently rendered as an interactive
/// Decision Card, the raw `Decision:` block is stripped from that bubble so it doesn't duplicate.
pub fn render_rows(
    rows: &[transcript::Row],
    turn_durations: &HashMap<usize, u64>,
    is_streaming: bool,
    active_decision_row: Option<usize>,
) -> Vec<Value> {
    struct ActivityItem {
        row_idx: usize,
        kind: &'static str,
        summary_label: String,
        html: String,
    }

    let mut out = Vec::with_capacity(rows.len());
    let mut group: Vec<ActivityItem> = Vec::new();
    let mut group_start_idx: usize = 0;

    let flush_group = |group: &mut Vec<ActivityItem>, start_idx: usize, active: bool, out: &mut Vec<Value>| {
        if group.is_empty() {
            return;
        }
        if group.len() == 1 {
            let item = group.remove(0);
            out.push(json!({
                "kind": item.kind,
                "sig": format!("s:{}:{}", item.row_idx, item.html.len()),
                "html": item.html,
            }));
            return;
        }

        let mut reads = 0usize;
        let mut edits = 0usize;
        let mut cmds = 0usize;
        for item in group.iter() {
            match item.kind {
                "tool_edit" => edits += 1,
                "tool_cmd" => cmds += 1,
                "tool_read" => reads += 1,
                _ => {}
            }
        }
        let step_count = reads + edits + cmds;
        let title = if active {
            format!("Working · {} step{}", step_count.max(1), if step_count == 1 { "" } else { "s" })
        } else {
            let mut parts = Vec::new();
            if edits > 0 {
                parts.push(format!("Edited {edits} file{}", if edits == 1 { "" } else { "s" }));
            }
            if cmds > 0 {
                parts.push(format!("Ran {cmds} command{}", if cmds == 1 { "" } else { "s" }));
            }
            if reads > 0 {
                parts.push(format!("Inspected {reads} item{}", if reads == 1 { "" } else { "s" }));
            }
            if parts.is_empty() {
                format!("Thought through {} steps", group.len())
            } else {
                parts.join(" · ")
            }
        };

        let latest = group
            .iter()
            .rev()
            .find(|it| !it.summary_label.is_empty())
            .map(|it| it.summary_label.as_str())
            .unwrap_or("");
        let dot_cls = if active { "thinking-dot" } else { "tool-dot done" };
        let inner: String = group
            .iter()
            .map(|it| format!("<div class=\"row {}\">{}</div>", it.kind, it.html))
            .collect();
        let total_len: usize = group.iter().map(|it| it.html.len()).sum();

        out.push(json!({
            "kind": "activity_group",
            "sig": format!("ag:{start_idx}:{}:{active}:{total_len}", group.len()),
            "html": format!(
                "<details class=\"activity-outer\"><summary class=\"activity-summary\"><span class=\"{dot_cls}\"></span><span class=\"activity-title\">{}</span><span class=\"activity-latest\">{}</span></summary><div class=\"activity-items\">{inner}</div></details>",
                escape_html(&title),
                escape_html(latest)
            ),
        }));
        group.clear();
    };

    let mut i = 0;
    while i < rows.len() {
        match &rows[i] {
            transcript::Row::ToolCall { name, .. } | transcript::Row::ToolResult { name, .. }
                if name == "propose_task" || name == "update_plan" =>
            {
                i += 1;
                continue;
            }
            transcript::Row::Approval { decision: Some(transcript::Decision::Allow), .. } => {
                i += 1;
                continue;
            }
            _ => {}
        }

        if let (
            transcript::Row::ToolCall { name, input },
            Some(transcript::Row::ToolResult { name: res_name, output }),
        ) = (&rows[i], rows.get(i + 1))
        {
            if name == res_name {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let target = tool_arg_preview(input);
                let summary_label = if target.is_empty() {
                    name.clone()
                } else {
                    format!("{name} {target}")
                };
                let label = if target.is_empty() {
                    escape_html(name)
                } else {
                    format!("{} <span class=\"muted\">{}</span>", escape_html(name), escape_html(&target))
                };
                let kind = match name.as_str() {
                    "write" | "edit" => "tool_edit",
                    "exec" => "tool_cmd",
                    _ => "tool_read",
                };
                group.push(ActivityItem {
                    row_idx: i,
                    kind,
                    summary_label,
                    html: format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{label}</summary><pre class=\"tool-body\">{}\n\n{}</pre></details>",
                        escape_html(input),
                        escape_html(output)
                    ),
                });
                if let Some(&secs) = turn_durations.get(&(i + 1)) {
                    flush_group(&mut group, group_start_idx, false, &mut out);
                    out.push(turn_divider_row(i + 1, secs));
                }
                i += 2;
                continue;
            }
        }

        match &rows[i] {
            transcript::Row::Reasoning(text) => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let latest = latest_thought_line(text);
                group.push(ActivityItem {
                    row_idx: i,
                    kind: "reasoning",
                    summary_label: latest.clone(),
                    html: format!(
                        "<details><summary class=\"thinking-summary\"><span class=\"thinking-dot\"></span><span class=\"thinking-label\">Thinking</span><span class=\"thinking-preview\">{}</span></summary><pre>{}</pre></details>",
                        escape_html(&latest),
                        escape_html(text)
                    ),
                });
            }
            transcript::Row::ToolCall { name, input } => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                let target = tool_arg_preview(input);
                let summary_label = if target.is_empty() {
                    format!("{name}…")
                } else {
                    format!("{name} {target}")
                };
                let kind = match name.as_str() {
                    "write" | "edit" => "tool_edit",
                    "exec" => "tool_cmd",
                    _ => "tool_read",
                };
                group.push(ActivityItem {
                    row_idx: i,
                    kind,
                    summary_label,
                    html: format!(
                        "<details><summary><span class=\"tool-dot running\"></span>{} <span class=\"muted\">{}</span></summary><pre class=\"tool-body\">{}</pre></details>",
                        escape_html(name),
                        escape_html(&target),
                        escape_html(input)
                    ),
                });
            }
            transcript::Row::ToolResult { name, output } => {
                if group.is_empty() {
                    group_start_idx = i;
                }
                group.push(ActivityItem {
                    row_idx: i,
                    kind: "tool_result",
                    summary_label: format!("{name} done"),
                    html: format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{} <span class=\"muted\">done</span></summary><pre class=\"tool-body\">{}</pre></details>",
                        escape_html(name),
                        escape_html(output)
                    ),
                });
            }
            _ => {
                flush_group(&mut group, group_start_idx, false, &mut out);
                if let Some(rendered) = render_row(i, &rows[i], active_decision_row == Some(i)) {
                    out.push(rendered);
                }
            }
        }

        if let Some(&secs) = turn_durations.get(&i) {
            flush_group(&mut group, group_start_idx, false, &mut out);
            out.push(turn_divider_row(i, secs));
        }
        i += 1;
    }

    flush_group(&mut group, group_start_idx, is_streaming, &mut out);
    out
}

fn turn_divider_row(after_idx: usize, secs: u64) -> Value {
    json!({
        "kind": "turn_divider",
        "sig": format!("td:{after_idx}:{secs}"),
        "html": format!("<span class=\"turn-divider-line\"></span><span>Worked for {secs}s</span><span class=\"turn-divider-line\"></span>"),
    })
}

fn render_row(idx: usize, row: &transcript::Row, strip_decision: bool) -> Option<Value> {
    Some(match row {
        transcript::Row::Prompt(text) => {
            let display = if text.starts_with("Build the next step for this workspace.") {
                "Build"
            } else if text.starts_with("Maintain this workspace.") {
                "Maintain"
            } else if text.starts_with("Run the auto direction loop") {
                "Auto"
            } else if text.starts_with("Given the same context, suggest one different next step") {
                "Suggest another"
            } else {
                text.as_str()
            };
            json!({
                "kind": "prompt",
                "sig": format!("p:{idx}:{}", display.len()),
                "html": escape_html(display),
            })
        }
        transcript::Row::Assistant(text) => {
            let visible = if strip_decision {
                strip_decision_blocks(text)
            } else {
                text.clone()
            };
            if visible.trim().is_empty() {
                return None;
            }
            let mut html = String::new();
            let parser = MdParser::new_ext(&visible, MdOptions::ENABLE_STRIKETHROUGH | MdOptions::ENABLE_TABLES);
            md_html::push_html(&mut html, parser);
            json!({
                "kind": "assistant",
                "sig": format!("a:{idx}:{}:{strip_decision}", visible.len()),
                "html": format!(
                    "<div class=\"assistant-body\">{}</div><div class=\"msg-actions\"><button class=\"msg-action-btn\" data-action=\"copy-msg\">Copy</button></div>",
                    wrap_code_blocks(&html)
                ),
            })
        }
        transcript::Row::Reasoning(text) => {
            let latest = latest_thought_line(text);
            json!({
                "kind": "reasoning",
                "sig": format!("r:{idx}:{}", text.len()),
                "html": format!(
                    "<details><summary class=\"thinking-summary\"><span class=\"thinking-dot\"></span><span class=\"thinking-label\">Thinking</span><span class=\"thinking-preview\">{}</span></summary><pre>{}</pre></details>",
                    escape_html(&latest),
                    escape_html(text)
                ),
            })
        }
        transcript::Row::ToolCall { name, input } => json!({
            "kind": "tool_call",
            "sig": format!("tc:{idx}:{name}:{}", input.len()),
            "html": format!(
                "<details><summary><span class=\"tool-dot running\"></span>{} <span class=\"muted\">running</span></summary><pre class=\"tool-body\">{}</pre></details>",
                escape_html(name),
                escape_html(input)
            ),
        }),
        transcript::Row::ToolResult { name, output } => json!({
            "kind": "tool_result",
            "sig": format!("tr:{idx}:{name}:{}", output.len()),
            "html": format!(
                "<details><summary><span class=\"tool-dot done\"></span>{} <span class=\"muted\">done</span></summary><pre class=\"tool-body\">{}</pre></details>",
                escape_html(name),
                escape_html(output)
            ),
        }),
        transcript::Row::Diff { path, diff } => json!({
            "kind": "diff",
            "sig": format!("d:{idx}:{path}:{}", diff.len()),
            "html": format!(
                "<div class=\"diff-card\"><div class=\"diff-card-header\"><span>{}</span></div><pre class=\"diff-body\">{}</pre></div>",
                escape_html(path),
                render_diff_html(diff)
            ),
        }),
        transcript::Row::Approval { call_id, name, input, decision, .. } => {
            let footer = match decision {
                None => format!(
                    "<div class=\"dc-actions\"><button class=\"btn-primary btn-sm\" data-action=\"allow\" data-call-id=\"{}\">Allow</button><button class=\"btn-ghost btn-sm\" data-action=\"deny\" data-call-id=\"{}\">Deny</button></div>",
                    escape_html(call_id),
                    escape_html(call_id)
                ),
                Some(transcript::Decision::Allow) => "<div class=\"dc-resolved\">Allowed</div>".to_string(),
                Some(_) => "<div class=\"dc-resolved\">Denied</div>".to_string(),
            };
            json!({
                "kind": "approval",
                "sig": format!("ap:{idx}:{call_id}:{decision:?}"),
                "html": format!(
                    "<div class=\"decision-card\"><div class=\"dc-kicker\">Approval required</div><div class=\"dc-question\">Run <code>{}</code>?</div><pre class=\"tool-body\">{}</pre>{footer}</div>",
                    escape_html(name),
                    escape_html(input)
                ),
            })
        }
        transcript::Row::Proposal { title, description, decision, .. } => {
            let footer = match decision {
                None => format!(
                    "<div class=\"dc-actions\"><button class=\"btn-primary btn-sm\" data-action=\"accept\" data-row-index=\"{idx}\">Accept task</button><button class=\"btn-ghost btn-sm\" data-action=\"another\">Suggest another</button><button class=\"btn-ghost btn-sm\" data-action=\"decline\" data-row-index=\"{idx}\">Decline</button></div>"
                ),
                Some(transcript::Decision::Accept) => "<div class=\"dc-resolved\">Accepted — running in fresh context</div>".to_string(),
                Some(_) => "<div class=\"dc-resolved\">Declined</div>".to_string(),
            };
            json!({
                "kind": "proposal",
                "sig": format!("pr:{idx}:{decision:?}:{}", title.len()),
                "html": format!(
                    "<div class=\"decision-card\"><div class=\"dc-kicker\">Suggested task</div><div class=\"dc-question\">{}</div><div class=\"dc-option-detail\">{}</div>{footer}</div>",
                    escape_html(title),
                    render_inline_code(description)
                ),
            })
        }
        transcript::Row::Failure { error } => json!({
            "kind": "failure",
            "sig": format!("f:{idx}:{}", error.len()),
            "html": escape_html(error),
        }),
        transcript::Row::Cancelled => json!({
            "kind": "cancelled",
            "sig": format!("c:{idx}"),
            "html": "Turn cancelled.",
        }),
        transcript::Row::Direction(_) => json!({
            "kind": "direction",
            "sig": format!("dir:{idx}"),
            "html": "",
        }),
    })
}

/// Keep only the short context lead-in before the first `Decision:` block so the
/// interactive Decision Card isn't duplicated as raw markdown above it.
pub fn strip_decision_blocks(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().strip_prefix("<function=").unwrap_or(line.trim());
        let cleaned = trimmed.trim_start_matches("**").trim();
        if cleaned.get(..9).is_some_and(|head| head.eq_ignore_ascii_case("decision:")) {
            break;
        }
        kept.push(line);
    }
    kept.join("\n").trim().to_string()
}

fn tool_arg_preview(input: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(input) else {
        return String::new();
    };
    for key in ["path", "command", "title", "pattern"] {
        if let Some(s) = val.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(60).collect();
            }
        }
    }
    String::new()
}

fn latest_thought_line(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let normalized: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let preview: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn render_diff_html(diff: &str) -> String {
    diff.lines()
        .map(|line| {
            let cls = if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff --git")
                || line.starts_with("new file")
                || line.starts_with("index ")
            {
                "meta"
            } else if line.starts_with("@@") {
                "hunk"
            } else if line.starts_with('+') {
                "add"
            } else if line.starts_with('-') {
                "del"
            } else {
                ""
            };
            format!("<span class=\"diff-line {cls}\">{}</span>", escape_html(line))
        })
        .collect()
}

/// Wrap each fenced-code `<pre>…</pre>` block in a `.code-block` container with a small
/// Copy button. Only assistant-markdown `<pre>` blocks are touched (classless ones);
/// tool bodies use `class="tool-body"` and are skipped.
pub fn wrap_code_blocks(html: &str) -> String {
    const OPEN: &str = "<div class=\"code-block\"><button class=\"code-copy-btn\" data-action=\"copy-code\">Copy</button>";
    const CLOSE: &str = "</div>";
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let Some(idx) = rest.find("<pre>") else {
            out.push_str(rest);
            break;
        };
        let Some(end) = rest[idx..].find("</pre>") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..idx]);
        out.push_str(OPEN);
        out.push_str(&rest[idx..idx + end + "</pre>".len()]);
        out.push_str(CLOSE);
        rest = &rest[idx + end + "</pre>".len()..];
    }
    out
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_inline_code(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_code = false;
    for part in s.split('`') {
        if in_code {
            out.push_str("<code>");
            out.push_str(&escape_html(part));
            out.push_str("</code>");
        } else {
            out.push_str(&escape_html(part));
        }
        in_code = !in_code;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_consecutive_tool_burst_into_activity_group() {
        let rows = vec![
            transcript::Row::ToolCall { name: "exec".into(), input: r#"{"command":"ls"}"#.into() },
            transcript::Row::ToolResult { name: "exec".into(), output: "a.rs".into() },
            transcript::Row::ToolCall { name: "edit".into(), input: r#"{"path":"a.rs"}"#.into() },
            transcript::Row::ToolResult { name: "edit".into(), output: "edited a.rs".into() },
            transcript::Row::Assistant("All done.".into()),
        ];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0]["kind"], "activity_group");
        assert!(rendered[0]["html"].as_str().unwrap().contains("Edited 1 file · Ran 1 command"));
        assert_eq!(rendered[1]["kind"], "assistant");
    }

    #[test]
    fn strips_raw_decision_block_when_decision_card_is_active() {
        let raw = "Context line.\n\nDecision: Pick stack?\n- Rust (Recommended) — fast.\nRule: Pick Rust.";
        assert_eq!(strip_decision_blocks(raw), "Context line.");
    }

    /// A reply containing a fenced code block, used to verify copy buttons and escaping.
    const REPLY: &str = concat!(
        "Here is an example:\n\n",
        "```rust\nfn main() {\n    println!(\"<hi> & bye\");\n}\n```\n",
    );

    fn assistant_row_html(text: &str) -> String {
        let rows = vec![transcript::Row::Assistant(text.to_string())];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        rendered[0]["html"].as_str().unwrap().to_string()
    }

    #[test]
    fn fenced_code_block_gets_a_copy_code_button() {
        let html = assistant_row_html(REPLY);
        assert!(
            html.contains("<div class=\"code-block\"><button class=\"code-copy-btn\" data-action=\"copy-code\">Copy</button><pre>"),
            "fenced block should be wrapped with a copy button: {html}"
        );
        assert!(html.contains("</pre></div>"), "the wrapper should close after the pre: {html}");
    }

    #[test]
    fn fenced_code_block_keeps_escaped_code_text() {
        let html = assistant_row_html(REPLY);
        assert!(
            html.contains("println!(\"&lt;hi&gt; &amp; bye\");"),
            "code text must survive with HTML escaping intact: {html}"
        );
    }

    #[test]
    fn reply_without_code_block_gets_no_copy_button() {
        let html = assistant_row_html("Just text and `inline code`.");
        assert!(!html.contains("copy-code"), "no fenced block means no copy button: {html}");
        assert!(html.contains("copy-msg"), "the message-level Copy button remains: {html}");
    }
}
