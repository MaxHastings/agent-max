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
        link_path: Option<String>,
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
        let latest_html = if let Some(item) = group
            .iter()
            .rev()
            .find(|it| it.link_path.is_some() && !it.summary_label.is_empty())
        {
            file_link_button(item.link_path.as_deref().unwrap_or(""), "activity-latest")
        } else {
            escape_html(latest)
        };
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
                latest_html
            ),
        }));
        group.clear();
    };

    let mut i = 0;
    let mut reaction_turn_end = 0;
    while i < rows.len() {
        if matches!(&rows[i],transcript::Row::Prompt(_)) {
            let end=rows[i+1..].iter().position(|r|matches!(r,transcript::Row::Prompt(_))).map_or(rows.len(),|next|i+1+next);
            if let Some(emoji)=rows[i+1..end].iter().find_map(|r|if let transcript::Row::DeskReaction(emoji)=r{Some(emoji)}else{None}) {
                flush_group(&mut group,group_start_idx,false,&mut out);
                if let Some(mut row)=render_row(i,&rows[i],false){
                    // The user bubble is its own text element. The reaction is
                    // an attributed sibling, never part of the user's content.
                    let label=reaction_accessible_label(emoji);
                    row["html"]=json!(format!("{}<span class=\"desk-reaction\" role=\"img\" aria-label=\"{}\" title=\"{}\">{}</span>",row["html"].as_str().unwrap_or(""),escape_html(&label),escape_html(&label),escape_html(emoji)));
                    row["sig"]=json!(format!("reaction:{}:{emoji}",row["sig"].as_str().unwrap_or("")));
                    out.push(row);
                }
                // Suppress reaction-only reasoning, not unrelated asynchronous
                // job receipts that may arrive between this prompt and the next.
                reaction_turn_end=end;
                i+=1;continue;
            }
        }
        if matches!(&rows[i],transcript::Row::Prompt(text)if text.starts_with("Desk review ·")){
            let end=rows[i+1..].iter().position(|row|matches!(row,transcript::Row::Prompt(_))).map_or(rows.len(),|next|i+1+next);
            if !rows[i+1..end].iter().any(|row|matches!(row,transcript::Row::DeskProposal{..}|transcript::Row::Failure{..}|transcript::Row::Cancelled)){
                flush_group(&mut group,group_start_idx,false,&mut out);
                i=end;
                continue;
            }
        }
        if i<reaction_turn_end&&matches!(&rows[i],transcript::Row::Reasoning(_)|transcript::Row::DeskReaction(_)){
            i+=1;continue;
        }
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
                let preview = tool_arg_preview(input);
                let summary_label = if preview.label.is_empty() {
                    name.clone()
                } else {
                    format!("{name} {}", preview.label)
                };
                let html = match preview.path.as_deref() {
                    Some(path) => format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{} {}</summary><pre class=\"tool-body\">{}\n\n{}</pre></details>",
                        escape_html(name),
                        file_link_button(path, "muted"),
                        escape_html(input),
                        escape_html(output)
                    ),
                    None => format!(
                        "<details><summary><span class=\"tool-dot done\"></span>{} <span class=\"muted\">{}</span></summary><pre class=\"tool-body\">{}\n\n{}</pre></details>",
                        escape_html(name),
                        escape_html(&preview.label),
                        escape_html(input),
                        escape_html(output)
                    ),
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
                    link_path: preview.path.clone(),
                    html,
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
                    link_path: None,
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
                let preview = tool_arg_preview(input);
                let summary_label = if preview.label.is_empty() {
                    format!("{name}…")
                } else {
                    format!("{name} {}", preview.label)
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
                    link_path: preview.path.clone(),
                    html: match preview.path.as_deref() {
                        Some(path) => format!(
                            "<details><summary><span class=\"tool-dot running\"></span>{} {}</summary><pre class=\"tool-body\">{}</pre></details>",
                            escape_html(name),
                            file_link_button(path, "muted"),
                            escape_html(input)
                        ),
                        None => format!(
                            "<details><summary><span class=\"tool-dot running\"></span>{} <span class=\"muted\">{}</span></summary><pre class=\"tool-body\">{}</pre></details>",
                            escape_html(name),
                            escape_html(&preview.label),
                            escape_html(input)
                        ),
                    },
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
                    link_path: None,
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

fn reaction_accessible_label(emoji:&str)->String{
    let meaning=match emoji{
        "👍"=>"thumbs up","❤️"=>"heart","😂"=>"laugh","🎉"=>"celebration","🙌"=>"raised hands","🙂"=>"smile",_=>emoji
    };
    format!("Agent Max reacted with {meaning}")
}

fn render_row(idx: usize, row: &transcript::Row, strip_decision: bool) -> Option<Value> {
    Some(match row {
        transcript::Row::Prompt(text) => {
            let display = if text.starts_with("Desk review ·") {
                "Desk checked project progress"
            } else if text.starts_with("Build the next step for this workspace.") {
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
                "html": format!("<div class=\"prompt-bubble\">{}</div>",escape_html(display)),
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
            use pulldown_cmark::{Event as MdEvent,Tag as MdTag};
            md_html::push_html(&mut html, parser.map(|event| match event {
                MdEvent::Html(raw) | MdEvent::InlineHtml(raw) => MdEvent::Text(raw),
                MdEvent::Start(MdTag::Link{link_type,dest_url,title,id})=>{
                    let safe=dest_url.starts_with("https://")||dest_url.starts_with("http://")||dest_url.starts_with("mailto:")||dest_url.starts_with('#');
                    MdEvent::Start(MdTag::Link{link_type,dest_url:if safe{dest_url}else{"#".into()},title,id})
                }
                other => other,
            }));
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
                "<div class=\"diff-card\"><div class=\"diff-card-header\">{}</div><pre class=\"diff-body\">{}</pre></div>",
                file_link_button(path, "diff-path"),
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
        transcript::Row::Proposal { .. } | transcript::Row::Planning{..} => {
            let (title,description,decision,roadmap)=match row{
                transcript::Row::Proposal{title,description,decision,..}=>(title.clone(),description.clone(),decision,false),
                transcript::Row::Planning{result,decision,..}=>{
                    if let Some((title,description))=result.proposal_text(){(title,description,decision,matches!(result,protocol::planning::Result::Roadmap{..}))}
                    else{match result{
                        protocol::planning::Result::NoWork{summary}=>return Some(json!({"kind":"assistant","sig":format!("no-work:{idx}"),"html":escape_html(summary)})),
                        _=>return None
                    }}
                },
                _=>unreachable!()
            };
            let accept_label = if roadmap { "Approve &amp; save" } else { "Accept task" };
            let footer = match decision {
                None if matches!(row,transcript::Row::Proposal{..})=>" <div class=\"dc-resolved\">Historical proposal · run Build again to refresh</div>".to_string(),
                None => format!(
                    "<div class=\"dc-actions\"><button class=\"btn-primary btn-sm\" data-action=\"accept\" data-row-index=\"{idx}\">{accept_label}</button><button class=\"btn-ghost btn-sm\" data-action=\"another\">Suggest another</button><button class=\"btn-ghost btn-sm\" data-action=\"decline\" data-row-index=\"{idx}\">Decline</button></div>"
                ),
                Some(transcript::Decision::Accept) if roadmap => "<div class=\"dc-resolved\">Approved roadmap saved</div>".to_string(),
                Some(transcript::Decision::Accept) => "<div class=\"dc-resolved\">Accepted — running in fresh context</div>".to_string(),
                Some(_) => "<div class=\"dc-resolved\">Declined</div>".to_string(),
            };
            let kicker=if roadmap{"Project direction"}else{"Suggested task"};
            let detail=if roadmap{
                let verify="<div class=\"dc-option-detail roadmap-verify\">Existing Verify stays unchanged.</div>";
                format!("{verify}<pre class=\"roadmap-preview\">{}</pre>",escape_html(&description))
            }
                else{format!("<div class=\"dc-option-detail\">{}</div>",render_inline_code(&description))};
            json!({
                "kind": "proposal",
                "sig": format!("pr:{idx}:{decision:?}:{}", title.len()),
                "html": format!(
                    "<div class=\"decision-card\"><div class=\"dc-kicker\">{kicker}</div><div class=\"dc-question\">{}</div>{detail}{footer}</div>",
                    escape_html(&title)
                ),
            })
        }
        transcript::Row::DeskProposal { proposal_id, proposal, outcome } => {
            // A directly authorized read-only request already has a complete conversational receipt.
            if proposal_id.starts_with("direct-") && outcome.is_some(){return None;}
            let (title, detail) = match proposal {
                protocol::desk::Proposal::VerifyWorkspace{workspace,check_mode,focus,..}=>(
                    "Verify existing project without edits".to_string(),
                    format!("<div class=\"dc-option-detail\"><code>{}</code><br>{}</div>",escape_html(workspace),escape_html(match check_mode{protocol::desk::VerificationMode::Behavior=>focus.as_deref().unwrap_or("Temporary confined behavior check"),protocol::desk::VerificationMode::Saved=>"Run the existing authoritative saved check.",protocol::desk::VerificationMode::ExactCommand=>"Run the human-specified literal command in confinement.",protocol::desk::VerificationMode::Legacy=>"Historical verification request; choose an explicit fresh mode before running."}))
                ),
                protocol::desk::Proposal::RegisterWorkspace{workspace,..}=>(
                    "Register existing workspace".to_string(),
                    format!("<div class=\"dc-option-detail\"><code>{}</code><br>Register only; no project files changed.</div>",escape_html(workspace))
                ),
                protocol::desk::Proposal::CreateWorkspace { workspace, direction, start_build } => (
                    "Create new workspace".to_string(),
                    format!("<div class=\"dc-option-detail\"><strong>New folder</strong><br><code>{}</code><br>Initialize Git, save Direction, and register this workspace. {} Existing folders will not be changed.</div><details{}><summary>Initial project direction</summary><pre class=\"roadmap-preview\">{}</pre></details>",escape_html(workspace),if *start_build {"Start read-only Build afterward."} else {"No investigation will start."},if outcome.is_none(){" open"}else{""},escape_html(direction))
                ),
                protocol::desk::Proposal::SelfUpdate{..}=>(
                    "Prepare a verified Agent Max update".to_string(),
                    r#"<div class="dc-option-detail">Build, workspace tests, Clippy, release build and real packaged smoke. Installing requires separate approval.</div>"#.to_string(),
                ),
                protocol::desk::Proposal::Direction { summary, content, expected, expected_legacy,.. } => (
                    "Update project direction".to_string(),
                    {
                        let old=expected.as_deref().or(expected_legacy.as_deref()).unwrap_or("");
                        let prior=protocol::task_scope::verify_command(old);
                        let next=protocol::task_scope::verify_command(content);
                        let gate=if prior!=next{format!("<p class=\"dc-option-detail\"><strong>Verify Command changes</strong><br>From: <code>{}</code><br>To: <code>{}</code></p>",escape_html(prior.as_deref().unwrap_or("None")),escape_html(next.as_deref().unwrap_or("None")))}else{String::new()};
                        format!("<div class=\"dc-option-detail\">{}</div>{gate}<details><summary>Exact proposed direction</summary><pre class=\"tool-body\">{}</pre></details>",escape_html(summary),escape_html(content))
                    }
                ),
                protocol::desk::Proposal::Dispatch { action, prompt, .. } => (
                    format!("Dispatch {}", action.label()),
                    format!("<div class=\"dc-option-detail\">{}</div>", escape_html(prompt.as_deref().unwrap_or("Use the workspace’s current saved direction.")))
                ),
            };
            let footer = match outcome {
                Some(outcome) => format!("<div class=\"dc-resolved\">{}</div>", escape_html(outcome)),
                None => format!("<div class=\"dc-actions\"><button class=\"btn-ghost btn-sm\" data-action=\"desk-approve\" data-proposal-id=\"{}\">Approve</button><button class=\"btn-ghost btn-sm\" data-action=\"desk-decline\" data-proposal-id=\"{}\">Decline</button></div>", escape_html(proposal_id), escape_html(proposal_id)),
            };
            let name=std::path::Path::new(proposal.workspace()).file_name().and_then(|name|name.to_str()).unwrap_or(proposal.workspace());
            json!({"kind":"desk-proposal","sig":format!("desk:{proposal_id}:{outcome:?}"),"html":format!(
                "<div class=\"desk-action\"><div class=\"desk-action-title\"><span title=\"{}\">{}</span> · {}</div>{detail}{footer}</div>",
                escape_html(proposal.workspace()),escape_html(name),escape_html(&title))
            })
        },
        transcript::Row::DeskReaction(_) => return None,
        transcript::Row::DeskJobOutcome{proposal_id,text,headline,artifacts}=>{
            let html=if let (Some(headline),Some(artifacts))=(headline,artifacts){
                let files=artifacts.changed_files.iter().filter(|p|protocol::evidence::public_path(p)&&p.as_str()!="PROJECT_DIRECTION.md").take(12).map(|path|format!("<button class=\"file-link\" data-action=\"reveal-desk-file\" data-job-id=\"{}\" data-path=\"{}\" title=\"Show this recorded file in Finder\">{}</button>",escape_html(proposal_id),escape_html(path),escape_html(path))).collect::<Vec<_>>();
                format!("<details class=\"desk-terminal\"><summary>{}</summary><div class=\"desk-terminal-detail\">{}{}</div></details>",escape_html(headline),escape_html(text),if files.is_empty(){String::new()}else{format!("<div class=\"desk-terminal-files\">{}</div>",files.join(" "))})
            }else{escape_html(text)};
            json!({"kind":"desk-outcome","sig":format!("outcome:{idx}:{}:{}",text.len(),headline.as_deref().unwrap_or_default()),"proposal_id":proposal_id,"html":html})
        },
        transcript::Row::DeskAcknowledgment(text)=>json!({"kind":"assistant","sig":format!("desk-ack:{idx}:{}",text.len()),"html":format!("<div class=\"assistant-body\"><p>{}</p></div><div class=\"msg-actions\"><button class=\"msg-action-btn\" data-action=\"copy-msg\">Copy</button></div>",escape_html(text))}),
        transcript::Row::DeskOutcome(text)=>json!({"kind":"desk-outcome","sig":format!("outcome:{idx}:{}",text.len()),"html":escape_html(text)}),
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

/// The short label a tool card names beside the tool itself: the argument the operator cares
/// about first (`path`, then `command`, `title`, `pattern`), truncated so the row stays one line.
///
/// `path` is carried alongside the label so the renderer can turn that one label into a clickable
/// link into the Files tab; every other label is plain muted text.
struct ArgPreview {
    label: String,
    path: Option<String>,
}

fn tool_arg_preview(input: &str) -> ArgPreview {
    let Ok(val) = serde_json::from_str::<Value>(input) else {
        return ArgPreview { label: String::new(), path: None };
    };
    for key in ["path", "command", "title", "pattern"] {
        if let Some(s) = val.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return ArgPreview {
                    label: trimmed.chars().take(60).collect(),
                    path: if key == "path" { Some(trimmed.to_string()) } else { None },
                };
            }
        }
    }
    ArgPreview { label: String::new(), path: None }
}

/// One workspace-relative path as a quiet text button the window's transcript click delegate
/// handles as `open-file`: it selects the file and shows it in the Files tab. The path is escaped
/// in both the attribute and the label, so a path can never carry markup into the row.
fn file_link_button(path: &str, class: &str) -> String {
    format!(
        "<button class=\"file-link {class}\" data-action=\"open-file\" data-path=\"{}\" title=\"Open in Files\">{}</button>",
        escape_html(path),
        escape_html(path)
    )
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
    fn assistant_markup_cannot_create_native_decision_controls(){
        let rows=vec![transcript::Row::Assistant("[unsafe](javascript:alert(1)) <button data-action=\"trusted-check-allow\">Allow</button> [safe](https://example.com)".into())];
        let rendered=render_rows(&rows,&HashMap::new(),false,None);
        let html=rendered[0]["html"].as_str().unwrap();
        assert!(!html.contains("href=\"javascript:")&&!html.contains("<button data-action=\"trusted-check-allow"));
        assert!(html.contains("href=\"https://example.com"));
    }

    #[test]
    fn native_ack_uses_ordinary_assistant_bubble_and_escapes_receipt_text(){
        let rows=vec![transcript::Row::DeskAcknowledgment("Not dispatched: <button data-action=\"trusted-check-allow\">Unsafe</button>".into())];
        let rendered=render_rows(&rows,&HashMap::new(),false,None);
        assert_eq!(rendered.len(),1);assert_eq!(rendered[0]["kind"],"assistant");
        let html=rendered[0]["html"].as_str().unwrap();
        assert!(html.contains("assistant-body")&&html.contains("&lt;button"));
        assert!(!html.contains("<button data-action=\"trusted-check-allow"));
    }

    #[test]
    fn native_verified_terminal_collapses_exact_detail_and_local_relative_reveal(){
        let artifacts=protocol::evidence::RecordedArtifacts{workspace:"/fixture/Project".into(),verified_revision:protocol::revision::Revision{head:"head".into(),fingerprint:"exact".into(),branch:None,content_fingerprint:None},changed_files:vec!["index.html".into(),"private_key.txt".into(),"../outside".into()],public_changed_file_count:3};
        let rows=vec![transcript::Row::DeskJobOutcome{proposal_id:"native-job".into(),text:"Actual request: <button>untrusted</button>".into(),headline:Some("Built Project. Local check passed.".into()),artifacts:Some(artifacts)}];
        let rendered=render_rows(&rows,&HashMap::new(),false,None);
        let html=rendered[0]["html"].as_str().unwrap();
        assert!(html.starts_with("<details class=\"desk-terminal\"><summary>Built Project. Local check passed.</summary>"));
        assert!(html.contains("&lt;button&gt;")&&html.contains("data-job-id=\"native-job\" data-path=\"index.html\""));
        assert!(!html.contains("private_key.txt")&&!html.contains("../outside")&&!html.contains("/fixture/Project")&&!html.contains("<details open"));
    }

    #[test]
    fn reaction_is_attributed_outside_user_content_and_preserves_async_outcomes(){
        use protocol::Event;
        let mut t=transcript::Transcript::default();
        t.apply(&Event::TurnStarted{turn_id:1,prompt:"thanks <3".into()});
        t.apply(&Event::ReasoningDelta{turn_id:1,text:"Choose a reaction".into()});
        t.apply(&Event::DeskJobOutcome{proposal_id:"before".into(),message:"Worker finished before reaction".into(),model_receipt:String::new(),artifacts:None,saved_check_error:None});
        t.apply(&Event::DeskReaction{turn_id:1,emoji:"🙂".into()});
        t.apply(&Event::DeskReaction{turn_id:1,emoji:"❤️".into()}); // terminal duplicate ignored
        t.apply(&Event::DeskJobOutcome{proposal_id:"after".into(),message:"Worker finished after reaction".into(),model_receipt:String::new(),artifacts:None,saved_check_error:None});
        t.apply(&Event::TurnCompleted{turn_id:1});
        t.apply(&Event::TurnStarted{turn_id:2,prompt:"Next 🙂".into()});
        t.apply(&Event::DeskReaction{turn_id:1,emoji:"👍".into()}); // stale turn ignored
        let rows=render_rows(t.rows(),&HashMap::new(),false,None);
        assert_eq!(rows.len(),4);
        let html=rows[0]["html"].as_str().unwrap();
        assert!(html.starts_with("<div class=\"prompt-bubble\">thanks &lt;3</div><span class=\"desk-reaction\""));
        assert!(html.contains("aria-label=\"Agent Max reacted with smile\"")&&html.contains("🙂")&&!html.contains("❤️"));
        assert_eq!(rows[1]["kind"],"desk-outcome");assert!(rows[1]["html"].as_str().unwrap().contains("before reaction"));
        assert_eq!(rows[2]["kind"],"desk-outcome");assert!(rows[2]["html"].as_str().unwrap().contains("after reaction"));
        assert_eq!(rows[3]["html"],"<div class=\"prompt-bubble\">Next 🙂</div>");
        assert!(matches!(&t.rows()[0],transcript::Row::Prompt(p)if p=="thanks <3"));
    }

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

    /// The one row a tool pair renders: a single `render_rows` call with the call and its result.
    fn paired_html(name: &str, input: &str, output: &str) -> String {
        let rows = vec![
            transcript::Row::ToolCall { name: name.to_string(), input: input.to_string() },
            transcript::Row::ToolResult { name: name.to_string(), output: output.to_string() },
        ];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        assert_eq!(rendered.len(), 1, "a tool pair renders as one row");
        rendered[0]["html"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_write_pair_with_a_path_renders_a_clickable_file_link() {
        let html = paired_html("write", r#"{"path":"crates/gui/src/render.rs","content":"x"}"#, "wrote 1 row");
        assert!(
            html.contains("<button class=\"file-link muted\" data-action=\"open-file\" data-path=\"crates/gui/src/render.rs\" title=\"Open in Files\">crates/gui/src/render.rs</button>"),
            "the write pair should link its path into the Files tab: {html}"
        );
    }

    #[test]
    fn an_edit_pair_with_a_path_renders_a_clickable_file_link() {
        let html = paired_html("edit", r#"{"path":"README.md"}"#, "edited README.md");
        assert!(
            html.contains("data-action=\"open-file\" data-path=\"README.md\""),
            "the edit pair should link its path into the Files tab: {html}"
        );
    }

    #[test]
    fn a_tool_call_without_a_path_key_renders_no_file_link() {
        let html = paired_html("exec", r#"{"command":"cargo test --workspace"}"#, "ok");
        assert!(!html.contains("open-file"), "a command is not a file path: {html}");
        assert!(html.contains("cargo test --workspace"), "the command still shows as muted text: {html}");
    }

    #[test]
    fn a_read_call_without_a_path_key_renders_no_file_link() {
        let html = paired_html("grep", r#"{"pattern":"file-link","path":"."}"#, "3 matches");
        assert!(
            html.contains("data-path=\".\""),
            "the path is still linked when the call names one: {html}"
        );
        let no_path = paired_html("grep", r#"{"pattern":"file-link"}"#, "3 matches");
        assert!(!no_path.contains("open-file"), "with no path there is nothing to link: {no_path}");
    }

    #[test]
    fn a_link_path_is_escaped_so_it_never_becomes_markup() {
        let html = paired_html("write", r#"{"path":"a\"<b>&.rs"}"#, "wrote");
        assert!(
            html.contains("data-path=\"a&quot;&lt;b&gt;&amp;.rs\""),
            "the attribute must escape quotes, angle brackets and ampersands: {html}"
        );
        assert!(
            html.contains(">a&quot;&lt;b&gt;&amp;.rs</button>"),
            "the visible label must escape too: {html}"
        );
        assert!(
            !html.contains("<b>") && !html.contains("</b>"),
            "path text must never become an element: {html}"
        );
    }

    #[test]
    fn a_diff_row_path_header_is_clickable() {
        let rows = vec![transcript::Row::Diff {
            path: "crates/gui/src/render.rs".to_string(),
            diff: "--- a/crates/gui/src/render.rs\n+++ b/crates/gui/src/render.rs\n@@ -1 +1 @@\n-old\n+new\n".to_string(),
        }];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        let html = rendered[0]["html"].as_str().unwrap();
        assert!(
            html.contains("<div class=\"diff-card\"><div class=\"diff-card-header\"><button class=\"file-link diff-path\" data-action=\"open-file\" data-path=\"crates/gui/src/render.rs\""),
            "the diff card header should be a file link: {html}"
        );
    }

    #[test]
    fn an_activity_group_summary_links_the_step_that_named_a_file() {
        let rows = vec![
            transcript::Row::ToolCall { name: "edit".into(), input: r#"{"path":"crates/gui/src/render.rs"}"#.into() },
            transcript::Row::ToolResult { name: "edit".into(), output: "edited".into() },
            transcript::Row::ToolCall { name: "exec".into(), input: r#"{"command":"cargo test"}"#.into() },
            transcript::Row::ToolResult { name: "exec".into(), output: "ok".into() },
        ];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        assert_eq!(rendered.len(), 1);
        let html = rendered[0]["html"].as_str().unwrap();
        assert!(
            html.contains("<span class=\"activity-latest\"><button class=\"file-link activity-latest\" data-action=\"open-file\" data-path=\"crates/gui/src/render.rs\""),
            "the group's latest step should link its file: {html}"
        );
        assert!(
            html.contains("Edited 1 file · Ran 1 command"),
            "the group title still describes the burst: {html}"
        );
    }

    #[test]
    fn a_group_without_paths_has_no_file_link_in_its_summary() {
        let rows = vec![
            transcript::Row::Reasoning("Thinking about the harness.".into()),
            transcript::Row::ToolCall { name: "exec".into(), input: r#"{"command":"ls"}"#.into() },
            transcript::Row::ToolResult { name: "exec".into(), output: "a.rs".into() },
        ];
        let rendered = render_rows(&rows, &HashMap::new(), false, None);
        let html = rendered[0]["html"].as_str().unwrap();
        assert!(!html.contains("open-file"), "no path named means no file link: {html}");
    }
}
