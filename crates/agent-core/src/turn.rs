//! The native turn loop: stream a chat completion, run any tool calls it asks
//! for, feed the results back, and emit protocol events along the way.

use serde_json::{json, Value};

use crate::http::{CancelFlag, HttpError};
use crate::llm::Provider;
use crate::tools::ToolRegistry;
use protocol::Event;

/// Upper bound on tool-call rounds in one turn, so a chatty model cannot spin.
const MAX_TOOL_ROUNDS: usize = 16;

/// Run one turn against `prompt`, pushing every event to `emit` as it happens.
///
/// `messages` is the session conversation history: it is seeded with the system
/// prompt on first use and every user prompt, assistant reply, tool call, and
/// tool result is appended so later turns see the full conversation.
///
/// `cancel` is the shared cancellation flag: when it is set mid-stream the turn
/// stops and returns [`HttpError::Cancelled`] without recording the half-finished
/// assistant reply in the history.
pub fn run_turn(
    turn_id: u64,
    prompt: &str,
    messages: &mut Vec<Value>,
    client: &dyn Provider,
    tools: &ToolRegistry,
    cancel: &CancelFlag,
    emit: &mut dyn FnMut(Event),
) -> Result<(), HttpError> {
    emit(Event::TurnStarted { turn_id, prompt: prompt.to_string() });

    if messages.is_empty() {
        messages.push(json!({ "role": "system", "content": system_prompt(tools) }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    for _round in 1..=MAX_TOOL_ROUNDS {
        let specs = tools.specs();
        let completion = client.stream(&messages, &specs, cancel, &mut |delta: &str| {
            emit(Event::AssistantDelta { turn_id, text: delta.to_string() });
        })?;

        if completion.tool_calls.is_empty() {
            if !completion.content.is_empty() {
                messages.push(json!({ "role": "assistant", "content": completion.content }));
            }
            emit(Event::TurnCompleted { turn_id });
            return Ok(());
        }

        let mut assistant_message = json!({ "role": "assistant" });
        if !completion.content.is_empty() {
            assistant_message["content"] = json!(completion.content);
        }
        assistant_message["tool_calls"] = Value::Array(
            completion.tool_calls.iter().map(|call| call.to_message()).collect(),
        );
        messages.push(assistant_message);

        for call in &completion.tool_calls {
            emit(Event::ToolCall {
                turn_id,
                call_id: call.id.clone(),
                name: call.name.clone(),
                input: call.arguments.clone(),
            });

            let output = match tools.execute(&call.name, &call.arguments_value()) {
                Ok(output) => output,
                Err(reason) => {
                    eprintln!("agent-core: tool {} failed: {reason}", call.name);
                    format!("error: {reason}")
                }
            };

            emit(Event::ToolResult { turn_id, call_id: call.id.clone(), name: call.name.clone(), output: output.clone() });
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": output,
            }));
        }
    }

    eprintln!("agent-core: turn {turn_id} hit the {MAX_TOOL_ROUNDS}-round tool limit");
    emit(Event::TurnCompleted { turn_id });
    Ok(())
}

pub fn system_prompt(tools: &ToolRegistry) -> String {
    let specs = tools.specs();
    let names: Vec<String> = specs
        .iter()
        .filter_map(|spec| spec["function"]["name"].as_str())
        .map(str::to_string)
        .collect();
    format!(
        "You are a coding agent working in the workspace at {}.\n\
         Use the available tools ({}) to inspect and change the workspace instead of guessing.\n\
         When the work is done, reply with a short final message and no further tool calls.",
        tools.root().display(),
        names.join(", "),
    )
}
