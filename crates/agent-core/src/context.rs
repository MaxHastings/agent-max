//! In-memory context windowing: the outgoing chat-completions request is trimmed to a
//! byte budget so a long session stays inside a provider's context window, while the
//! conversation history and the session's `events.ndjson` log stay untouched.
//!
//! The trim is purely on the wire. [`window_for`] never mutates the history it is given:
//! the leading system prompt and the current user prompt always travel, and whole oldest
//! turns are dropped from the front — never an assistant `tool_calls` message separated
//! from the `tool` results that answer it. A relaunch therefore still rebuilds the full
//! conversation from the log, and only what a provider is asked to read is windowed.
//!
//! The budget is one launch's setting: `AGENT_CONTEXT_BUDGET` bytes when it carries a
//! number, and [`DEFAULT_BYTE_BUDGET`] otherwise.

use serde_json::Value;

/// Leave room for tool schemas and generation on a typical 64K local model.
/// Operators with larger windows can raise AGENT_CONTEXT_BUDGET.
pub const DEFAULT_BYTE_BUDGET: usize = 192 * 1024;

/// Environment variable carrying this launch's byte budget, in bytes.
pub const BUDGET_VARIABLE: &str = "AGENT_CONTEXT_BUDGET";

/// This launch's byte budget for one outgoing request's serialized messages.
///
/// A missing, blank, or unparsable value is not a setting: [`DEFAULT_BYTE_BUDGET`] answers.
pub fn byte_budget() -> usize {
    let configured = std::env::var(BUDGET_VARIABLE)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    match configured {
        Some(value) => match value.parse::<usize>() {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("agent-core: ignoring {BUDGET_VARIABLE}={value:?}: {err}");
                DEFAULT_BYTE_BUDGET
            }
        },
        None => DEFAULT_BYTE_BUDGET,
    }
}

pub fn wire_size(messages: &[Value]) -> usize {
    array_size(&messages.iter().map(serialized_length).collect::<Vec<_>>())
}

/// Preserve diagnostic headers and final lines. Only provider copies are edited.
fn excerpt(text: &str, limit: usize) -> String {
    let head = text.floor_char_boundary(limit / 2);
    let tail = text.ceil_char_boundary(text.len() - limit / 2);
    format!("{}\n[{} tool output bytes omitted]\n{}", &text[..head], tail-head, &text[tail..])
}

/// Compact older tool results first, keeping IDs and complete call/result groups.
/// Drop entire old turns only if excerpts alone cannot fit the request.
pub fn window_for(history: &[Value], byte_budget: usize) -> Vec<Value> {
    window_with_current(history, byte_budget, None)
}

/// Attach current observed context to the outgoing copy only. The durable user
/// message remains exactly what the user wrote, so it replays identically and
/// never presents old snapshots as current facts on later turns.
pub fn window_with_current(history: &[Value], byte_budget: usize, current: Option<(usize, &Value)>) -> Vec<Value> {
    let mut window = history.to_vec();
    if let Some((index, message)) = current {
        window[index] = message.clone();
    }
    let mut size = wire_size(&window);
    let target = byte_budget - byte_budget / 5;
    if size <= target { return window; }
    let limit = (byte_budget / 32).clamp(128, 4096);
    for message in &mut window {
        if size <= target { break; }
        if message["role"] != "tool" { continue; }
        if let Some(text) = message["content"].as_str().filter(|s| s.len() > limit + 64) {
            let before = serialized_length(message);
            message["content"] = Value::String(excerpt(text, limit));
            size = size.saturating_sub(before.saturating_sub(serialized_length(message)));
        }
    }
    if size <= byte_budget { return window; }
    let mut window = whole_turns(&window, byte_budget);
    // A single long autonomous turn can itself exceed the budget, especially
    // with large write arguments. Remove old groups only at assistant boundaries.
    let start = window.iter().rposition(|m| m["role"] == "user").map_or(0, |i| i + 1);
    let groups: Vec<_> = (start..window.len()).filter(|&i| window[i]["tool_calls"].is_array()).collect();
    if groups.len() > 1 {
        let mut remaining = wire_size(&window);
        let mut cut = start;
        for &next in groups.iter().skip(1) {
            if remaining <= byte_budget { break; }
            remaining = remaining.saturating_sub(wire_size(&window[cut..next]).saturating_sub(1));
            cut = next;
        }
        window.drain(start..cut);
    }
    // A short first request often contains the lasting goal. Preserve it as
    // historical user text only when there is room after the recent turns.
    let first = leading_system_count(history);
    if let Some(intent) = history.get(first).filter(|m| m["role"]=="user" && current.is_none_or(|(index,_)|index != first)) {
        if window.get(first)!=Some(intent) && serialized_length(intent)<=2048
            && wire_size(&window) + serialized_length(intent) < byte_budget {
            window.insert(first,intent.clone());
        }
    }
    window
}

#[test]
fn compact_window_retains_short_original_goal_and_latest_request() {
    use serde_json::json;
    let history=vec![json!({"role":"user","content":"Keep it native"}),
        json!({"role":"assistant","content":"large".repeat(1000)}),
        json!({"role":"user","content":"Now add a window"})];
    assert_eq!(window_for(&history,512),vec![history[0].clone(),history[2].clone()]);
}

#[test]
fn current_observation_is_not_a_second_historical_intent_during_tool_compaction() {
    use serde_json::json;
    let mut history = vec![json!({"role":"user","content":"Keep native"})];
    let observed = json!({"role":"user","content":"Keep native\nObserved current workspace status"});
    for id in 0..12 {
        history.push(json!({"role":"assistant","tool_calls":[{"id":id}]}));
        history.push(json!({"role":"tool","tool_call_id":id,"content":"result".repeat(20)}));
    }
    let window = window_with_current(&history, 420, Some((0,&observed)));
    assert_eq!(window.iter().filter(|m|m["role"]=="user").count(),1);
    assert_eq!(window.first(),Some(&observed));
    assert!(wire_size(&window)<=420);
    assert_eq!(history[0]["content"],"Keep native");
}

fn whole_turns(history: &[Value], byte_budget: usize) -> Vec<Value> {
    let lengths: Vec<usize> = history.iter().map(serialized_length).collect();
    let system_end = leading_system_count(history);
    // The current turn starts at the most recent user message. A history with no user
    // message keeps everything after the system prompt: there is no turn to hold on to.
    let current_turn = history
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(history.len())
        .max(system_end);

    // Turn boundaries walked back from the current turn to the system prompt: each candidate
    // keeps one more whole turn, so the serialized size only ever grows along the walk and the
    // first candidate over budget ends it with the newest window that fits.
    let mut cut = current_turn;
    for candidate in cut_candidates(history, system_end, current_turn) {
        if window_size(&lengths, system_end, candidate) > byte_budget {
            break;
        }
        cut = candidate;
    }

    let mut window = history[..system_end].to_vec();
    window.extend(tail_from(history, cut).iter().cloned());
    window
}

/// Every turn boundary the front may be cut at, narrowest window first: the current turn's own
/// start, then each earlier user message back down to the system prompt.
fn cut_candidates(history: &[Value], system_end: usize, current_turn: usize) -> Vec<usize> {
    let mut candidates = vec![current_turn];
    for index in (system_end..current_turn).rev() {
        if history[index]["role"] == "user" {
            candidates.push(index);
        }
    }
    candidates
}

/// The messages the window keeps after the system prompt: from `cut`, but never opening on a
/// bare `tool` result whose call was cut away with the turns before it.
fn tail_from(history: &[Value], cut: usize) -> &[Value] {
    let mut start = cut;
    while history.get(start).is_some_and(|message| message["role"] == "tool") {
        start += 1;
    }
    &history[start.min(history.len())..]
}

/// How many messages at the front of `history` are system messages.
fn leading_system_count(history: &[Value]) -> usize {
    history.iter().take_while(|message| message["role"] == "system").count()
}

/// The serialized size of the window that keeps the system prompt and everything from `cut`
/// onward: the leading system messages and the kept tail, each counted as its own JSON array.
fn window_size(lengths: &[usize], system_end: usize, cut: usize) -> usize {
    let system = array_size(&lengths[..system_end]);
    if cut >= lengths.len() {
        return system;
    }
    system + array_size(&lengths[cut..])
}

/// One JSON array of the given message lengths: every message, one byte per separating comma,
/// and the two brackets around the array. An empty array still costs its brackets.
fn array_size(lengths: &[usize]) -> usize {
    if lengths.is_empty() {
        return 2;
    }
    lengths.iter().sum::<usize>() + lengths.len() - 1 + 2
}

/// One message's compact JSON length in bytes.
fn serialized_length(message: &Value) -> usize {
    serde_json::to_vec(message).map(|bytes| bytes.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every message's compact JSON length, for building budgets that land between windows.
    fn lengths(history: &[Value]) -> Vec<usize> {
        history.iter().map(serialized_length).collect()
    }

    /// The size of a window that keeps the system prompt plus `history[from..]`.
    fn window_over(history: &[Value], from: usize) -> usize {
        window_size(&lengths(history), 1, from)
    }

    /// Plain turns: the system prompt, then one user prompt plus one reply each, then the current prompt.
    fn plain_turns(prompts: &[&str]) -> Vec<Value> {
        let mut history = vec![json!({ "role": "system", "content": "system prompt" })];
        for prompt in prompts {
            history.push(json!({ "role": "user", "content": *prompt }));
            history.push(json!({ "role": "assistant", "content": format!("reply to {prompt}") }));
        }
        history.push(json!({ "role": "user", "content": "current prompt" }));
        history
    }

    /// A turn that reads a file: user prompt, assistant `tool_calls`, its `tool` result, then a reply.
    fn tool_turn(history: &mut Vec<Value>, prompt: &str) {
        history.push(json!({ "role": "user", "content": prompt }));
        history.push(json!({
            "role": "assistant",
            "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "read", "arguments": "{}" } }],
        }));
        history.push(json!({ "role": "tool", "tool_call_id": "call_1", "content": "file contents" }));
        history.push(json!({ "role": "assistant", "content": format!("read {prompt}") }));
    }

    /// Tool messages in `window` whose call was cut away from in front of them.
    fn orphaned_tools(window: &[Value]) -> Vec<String> {
        let mut pending: Vec<String> = Vec::new();
        let mut orphans: Vec<String> = Vec::new();

        for message in window {
            match message["role"].as_str() {
                Some("assistant") => {
                    if let Some(calls) = message["tool_calls"].as_array() {
                        for call in calls {
                            if let Some(id) = call["id"].as_str() {
                                pending.push(id.to_string());
                            }
                        }
                    }
                }
                Some("tool") => {
                    let id = message["tool_call_id"].as_str().unwrap_or_default().to_string();
                    match pending.iter().position(|seen| *seen == id) {
                        Some(at) => { pending.remove(at); }
                        None => orphans.push(id),
                    }
                }
                _ => {}
            }
        }

        orphans
    }

    /// The user prompts in `window`, in order.
    fn user_prompts(window: &[Value]) -> Vec<String> {
        window
            .iter()
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn a_history_that_fits_travels_whole() {
        let history = plain_turns(&["first", "second"]);
        assert_eq!(window_for(&history, usize::MAX), history, "nothing over budget, nothing dropped");
    }

    #[test]
    fn the_system_prompt_and_current_prompt_never_leave() {
        let history = plain_turns(&["first", "second", "third", "fourth"]);
        let window = window_for(&history, 1);

        assert_eq!(window.len(), 2, "only the system prompt and the current prompt can survive, got {window:?}");
        assert_eq!(window[0]["role"], "system");
        assert_eq!(window[1]["content"], "current prompt");
    }

    #[test]
    fn oldest_whole_turns_drop_and_the_history_is_left_alone() {
        let history = plain_turns(&["first", "second", "third"]);
        // A budget that fits the two newest turns and no more: `first` and `second` are gone.
        let budget = window_over(&history, 5);
        let window = window_for(&history, budget);

        assert_eq!(user_prompts(&window), vec!["third".to_string(), "current prompt".to_string()], "got {window:?}");
        assert_eq!(window[0]["role"], "system", "the system prompt leads every window");
        assert_eq!(
            user_prompts(&history),
            vec!["first".to_string(), "second".to_string(), "third".to_string(), "current prompt".to_string()],
            "windowing only trims the request, never the history it was given"
        );
    }

    #[test]
    fn a_tool_call_travels_with_the_results_that_answer_it() {
        let mut history = vec![json!({ "role": "system", "content": "system prompt" })];
        history.push(json!({ "role": "user", "content": "first" }));
        history.push(json!({ "role": "assistant", "content": "looking" }));
        tool_turn(&mut history, "read the file");
        history.push(json!({ "role": "user", "content": "current prompt" }));

        // A budget that fits the tool turn and the current prompt, and not the turn before it.
        let window = window_for(&history, window_over(&history, 3));

        assert_eq!(user_prompts(&window), vec!["read the file".to_string(), "current prompt".to_string()], "got {window:?}");
        assert!(orphaned_tools(&window).is_empty(), "a tool result was cut from its call: {window:?}");
        assert!(
            window.iter().any(|message| message["role"] == "tool"),
            "the tool turn should have survived: {window:?}"
        );
    }

    #[test]
    fn a_budget_too_small_for_the_tool_turn_still_leaves_no_orphan_results() {
        let mut history = vec![json!({ "role": "system", "content": "system prompt" })];
        tool_turn(&mut history, "read the file");
        history.push(json!({ "role": "user", "content": "current prompt" }));

        let window = window_for(&history, window_over(&history, history.len() - 1));

        assert_eq!(user_prompts(&window), vec!["current prompt".to_string()], "only the current turn survives: {window:?}");
        assert!(orphaned_tools(&window).is_empty(), "a tool result was cut from its call: {window:?}");
    }

    #[test]
    fn an_empty_history_windows_to_nothing() {
        assert!(window_for(&[], 1024).is_empty());
    }

    #[test]
    fn a_launch_always_resolves_a_budget() {
        // Whatever this process carries in AGENT_CONTEXT_BUDGET, a launch resolves a real number.
        assert!(byte_budget() > 0, "the budget resolves to something usable");
    }
}


#[cfg(test)]
mod compaction_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compacts_utf8_without_mutating_the_original_or_losing_recent_results() {
        let log = format!("first{}last", "🦊".repeat(2200));
        let history = vec![
            json!({"role":"system","content":"policy"}),
            json!({"role":"user","content":"task"}),
            json!({"role":"assistant","tool_calls":[{"id":"a"},{"id":"b"}]}),
            json!({"role":"tool","tool_call_id":"a","content":log}),
            json!({"role":"tool","tool_call_id":"b","content":"recent"}),
        ];
        let window = window_for(&history, 10_000);
        assert_eq!(window.len(), history.len());
        let text = window[3]["content"].as_str().unwrap();
        assert!(text.starts_with("first") && text.ends_with("last") && text.contains("omitted"));
        assert_eq!(window[4], history[4]);
        assert_eq!(history[3]["content"], log);
    }

    #[test]
    fn one_long_turn_loses_only_complete_old_groups() {
        let mut history = vec![json!({"role":"user","content":"keep"})];
        for id in 0..12 {
            history.push(json!({"role":"assistant","tool_calls":[{"id":id}]}));
            history.push(json!({"role":"tool","tool_call_id":id,"content":"result"}));
        }
        let window = window_for(&history, 400);
        assert!(wire_size(&window) <= 400);
        assert_eq!(window[0], history[0]);
        assert_eq!(window.last(), history.last());
        for pair in window[1..].chunks(2) {
            assert_eq!(pair[0]["tool_calls"][0]["id"], pair[1]["tool_call_id"]);
        }
    }
}
