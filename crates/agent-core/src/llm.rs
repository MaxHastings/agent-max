//! Provider-agnostic model access: the [`Provider`] trait the turn loop consumes,
//! with the OpenAI-compatible streaming client as its only implementation.

use serde_json::{json, Value};

use crate::http::{post_stream, CancelFlag, Endpoint, HttpError};

/// One tool call the model asked for, with raw argument text still attached.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON arguments exactly as the model sent them.
    pub arguments: String,
}

impl ToolCall {
    /// Parsed arguments, falling back to an empty object when unparsable.
    pub fn arguments_value(&self) -> Value {
        serde_json::from_str::<Value>(&self.arguments).unwrap_or_else(|_| json!({}))
    }

    /// The OpenAI `tool_calls` entry to send back in the assistant message.
    pub fn to_message(&self) -> Value {
        json!({
            "id": self.id,
            "type": "function",
            "function": { "name": self.name, "arguments": self.arguments },
        })
    }
}

/// Everything one streamed completion produced.
#[derive(Debug, Clone)]
pub struct Completion {
    /// Concatenated assistant text.
    pub content: String,
    /// Tool calls requested by the model, in the order it emitted them.
    pub tool_calls: Vec<ToolCall>,
}

/// Streaming chat client configured from `AGENT_*` environment variables.
/// A model backend the turn loop can drive: it turns the conversation into one
/// streamed completion, and shapes the tool list into its own wire dialect.
///
/// This is the seam for further providers; [`ChatClient`] is the only
/// implementation today, so the wire format is unchanged.
pub trait Provider {
    /// Format the registry's tool specs for this provider's request body.
    ///
    /// An OpenAI-compatible provider sends the specs through unchanged.
    fn specs(&self, tools: &[Value]) -> Vec<Value>;

    /// POST one completion and stream it, handing assistant text to `on_delta`
    /// as it arrives and returning the full completion when the stream ends.
    ///
    /// `cancel` is the shared cancellation flag: when it is set mid-stream the
    /// completion ends with [`HttpError::Cancelled`].
    fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &CancelFlag,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<Completion, HttpError>;
}
pub struct ChatClient {
    endpoint: Endpoint,
    model: String,
    api_key: Option<String>,
}

/// Partial tool call while delta fragments stream in.
#[derive(Default)]
struct PendingToolCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

impl ChatClient {
    /// Read `AGENT_BASE_URL`, `AGENT_MODEL` and `AGENT_API_KEY` from the environment.
    pub fn from_env() -> Result<Self, HttpError> {
        let base_url = std::env::var("AGENT_BASE_URL").unwrap_or_default();
        if base_url.trim().is_empty() {
            return Err(HttpError::UnsupportedUrl(
                "AGENT_BASE_URL is not set; point it at an OpenAI-compatible endpoint".into(),
            ));
        }
        let model = std::env::var("AGENT_MODEL").unwrap_or_default();
        if model.trim().is_empty() {
            return Err(HttpError::UnsupportedUrl("AGENT_MODEL is not set".into()));
        }
        let api_key = std::env::var("AGENT_API_KEY").ok().map(|key| key.trim().to_string());

        Ok(ChatClient {
            endpoint: Endpoint::parse(base_url.trim())?,
            model,
            api_key: api_key.filter(|key| !key.is_empty()),
        })
    }
}

impl Provider for ChatClient {
    fn specs(&self, tools: &[Value]) -> Vec<Value> {
        // OpenAI-compatible endpoints take the registry's specs verbatim.
        tools.to_vec()
    }

    fn stream(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &CancelFlag,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<Completion, HttpError> {
        let tools = self.specs(tools);
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = json!("auto");
        }

        let mut stream = post_stream(&self.endpoint, "/chat/completions", self.api_key.as_deref(), cancel, &serde_json::to_vec(&body).expect("request body serialization is infallible"))?;

        let mut content = String::new();
        let mut pending: Vec<PendingToolCall> = Vec::new();

        while let Some(line) = stream.next_line()? {
            let payload = match line.strip_prefix("data:").map(str::trim) {
                Some(payload) => payload,
                None => continue,
            };
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            let chunk: Value = match serde_json::from_str(payload) {
                Ok(chunk) => chunk,
                Err(err) => {
                    eprintln!("agent-core: ignoring unparsable stream chunk: {err}");
                    continue;
                }
            };

            let choice = &chunk["choices"][0];
            if let Some(text) = choice["delta"]["content"].as_str() {
                if !text.is_empty() {
                    content.push_str(text);
                    on_delta(text);
                }
            }
            if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                for call in calls {
                    merge_delta(&mut pending, call);
                }
            }
        }

        let tool_calls = pending
            .into_iter()
            .enumerate()
            .filter(|(_, call)| !call.name.is_empty())
            .map(|(index, call)| ToolCall {
                id: call
                    .id
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("call_{}", index)),
                name: call.name,
                arguments: if call.arguments.trim().is_empty() { "{}".to_string() } else { call.arguments },
            })
            .collect();

        Ok(Completion { content, tool_calls })
    }
}

/// Fold one streamed `tool_calls` delta fragment into the accumulated call list.
fn merge_delta(pending: &mut Vec<PendingToolCall>, delta: &Value) {
    let index = delta["index"].as_u64().unwrap_or(0) as usize;
    while pending.len() <= index {
        pending.push(PendingToolCall::default());
    }
    let slot = &mut pending[index];

    if let Some(id) = delta["id"].as_str() {
        if !id.is_empty() {
            slot.id = Some(id.to_string());
        }
    }
    if let Some(name) = delta["function"]["name"].as_str() {
        slot.name.push_str(name);
    }
    if let Some(arguments) = delta["function"]["arguments"].as_str() {
        slot.arguments.push_str(arguments);
    }
}
