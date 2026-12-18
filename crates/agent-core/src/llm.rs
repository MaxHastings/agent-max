//! Provider-agnostic model access: the [`Provider`] trait the turn loop consumes,
//! with the OpenAI-compatible streaming client as its only implementation.

use serde_json::{json, Value};

use crate::http::{post_stream, CancelFlag, Endpoint, HttpError};
use crate::settings::Settings;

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
    pub prompt_tokens: Option<usize>,
    pub completion_tokens: Option<usize>,
    /// Concatenated assistant text.
    pub content: String,
    /// Tool calls requested by the model, in the order it emitted them.
    pub tool_calls: Vec<ToolCall>,
}

/// A model backend the turn loop can drive: it turns the conversation into one
/// streamed completion, and shapes the tool list into its own wire dialect.
///
/// This is the seam for further providers; [`ChatClient`] is the only
/// implementation today, so the wire format is unchanged.
/// One incremental chunk emitted while streaming a completion.
pub enum StreamChunk<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    ToolProgress { name: &'a str, bytes: usize, preview: String },
}

pub trait Provider {
    fn model(&self) -> &str;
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

    /// Like [`stream`], also forwarding streamed reasoning and tool-argument progress.
    fn stream_events(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &CancelFlag,
        on_chunk: &mut dyn FnMut(StreamChunk<'_>),
    ) -> Result<Completion, HttpError> {
        self.stream(messages, tools, cancel, &mut |text| on_chunk(StreamChunk::Text(text)))
    }
}
/// Streaming chat client driven by the workspace's resolved provider settings.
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
    /// Build the client from the settings one launch resolved: the endpoint and the model
    /// must be there, whichever source carried them, or the turn cannot be started.
    pub fn from_settings(settings: &Settings) -> Result<Self, HttpError> {
        let base_url = settings.base_url().ok_or_else(|| {
            HttpError::UnsupportedUrl("no provider base URL configured; set base_url in .pi/settings.json or AGENT_BASE_URL".into())
        })?;
        let model = settings.model().ok_or_else(|| {
            HttpError::UnsupportedUrl("no model configured; set model in .pi/settings.json or AGENT_MODEL".into())
        })?;

        Ok(ChatClient {
            endpoint: Endpoint::parse(base_url)?,
            model: model.to_string(),
            api_key: settings.api_key().map(str::to_string),
        })
    }
}

impl Provider for ChatClient {
    fn model(&self) -> &str {&self.model}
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
        self.stream_events(messages, tools, cancel, &mut |chunk| {
            if let StreamChunk::Text(text) = chunk {
                on_delta(text);
            }
        })
    }

    fn stream_events(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &CancelFlag,
        on_chunk: &mut dyn FnMut(StreamChunk<'_>),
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

        body["stream_options"] = json!({"include_usage":true});
        let send = |request: &Value| post_stream(&self.endpoint, "/chat/completions", self.api_key.as_deref(), cancel, &serde_json::to_vec(request).unwrap());
        let mut stream = match send(&body) {
            Err(HttpError::Status{code:400|422,body:message}) if message.contains("stream_options") || message.contains("include_usage") => {
                body.as_object_mut().unwrap().remove("stream_options");
                send(&body)?
            }
            response => response?,
        };
        let mut prompt_tokens=None;
        let mut completion_tokens=None;

        let mut content = String::new();
        let mut pending: Vec<PendingToolCall> = Vec::new();
        let mut last_tool_report = std::time::Instant::now();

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

            if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
                return Err(HttpError::Status { code: 200, body: error.to_string() });
            }
            if let Some(n)=chunk["usage"]["prompt_tokens"].as_u64().and_then(|n|usize::try_from(n).ok()){prompt_tokens=Some(n);}
            if let Some(n)=chunk["usage"]["completion_tokens"].as_u64().and_then(|n|usize::try_from(n).ok()){completion_tokens=Some(n);}
            let choice = &chunk["choices"][0];
            if let Some(reasoning) = choice["delta"]["reasoning_content"]
                .as_str()
                .or_else(|| choice["delta"]["reasoning"].as_str())
            {
                if !reasoning.is_empty() {
                    on_chunk(StreamChunk::Reasoning(reasoning));
                }
            }
            if let Some(text) = choice["delta"]["content"].as_str() {
                if !text.is_empty() {
                    content.push_str(text);
                    on_chunk(StreamChunk::Text(text));
                }
            }
            if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                for call in calls {
                    merge_delta(&mut pending, call);
                }
                if last_tool_report.elapsed() >= std::time::Duration::from_millis(120) {
                    if let Some(active) = pending.last() {
                        if !active.name.is_empty() {
                            on_chunk(StreamChunk::ToolProgress {
                                name: &active.name,
                                bytes: active.arguments.len(),
                                preview: live_tool_preview(&active.name, &active.arguments),
                            });
                            last_tool_report = std::time::Instant::now();
                        }
                    }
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

        Ok(Completion { content, tool_calls, prompt_tokens, completion_tokens })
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

/// Extract a live single-line preview from partially streamed tool-call JSON arguments
/// (e.g. `game.rs · pub fn update(&mut self, dt: f32) {` while streaming a `write`).
fn live_tool_preview(_name: &str, raw_args: &str) -> String {
    let path = extract_json_string_field(raw_args, "path");
    let body = extract_partial_string_tail(raw_args, "content")
        .or_else(|| extract_partial_string_tail(raw_args, "new_text"))
        .or_else(|| extract_partial_string_tail(raw_args, "command"))
        .or_else(|| extract_partial_string_tail(raw_args, "old_text"));

    match (path, body) {
        (Some(p), Some(line)) if !line.is_empty() => {
            let short_p = p.rsplit('/').next().unwrap_or(&p);
            format!("{short_p} · {line}")
        }
        (Some(p), _) => p,
        (None, Some(line)) => line,
        (None, None) => String::new(),
    }
}

fn extract_json_string_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = raw.find(&needle)? + needle.len();
    let rest = raw[start..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc {
            out.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_partial_string_tail(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = raw.find(&needle)? + needle.len();
    let rest = raw[start..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    // Decode just the last ~400 bytes of the partially streamed JSON string to grab the latest line.
    let tail = if rest.len() > 400 {
        let mut idx = rest.len() - 400;
        while !rest.is_char_boundary(idx) {
            idx += 1;
        }
        &rest[idx..]
    } else {
        rest
    };
    let mut decoded = String::with_capacity(tail.len());
    let mut chars = tail.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => decoded.push('\n'),
                Some('t') => decoded.push(' '),
                Some('"') => decoded.push('"'),
                Some('\\') => decoded.push('\\'),
                Some(other) => decoded.push(other),
                None => break,
            }
        } else if ch == '"' {
            break;
        } else {
            decoded.push(ch);
        }
    }
    let latest = decoded
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    let preview: String = latest.chars().take(100).collect();
    Some(preview)
}
