//! Wire protocol shared by the GUI and the local agent process.
//!
//! Messages are newline-delimited JSON (NDJSON): one JSON object per line,
//! tagged with a `"type"` field.

use serde::{Deserialize, Serialize};

/// A request sent from the GUI to the agent process (one per stdin line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Ask the agent to run one turn against a user prompt.
    StartTurn { prompt: String },
    /// Abandon the in-flight turn: the agent stops streaming and reports it as cancelled.
    Cancel { turn_id: u64 },
    /// Ask the agent process to exit cleanly.
    Shutdown,
}

/// An event emitted by the agent process (one per stdout line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TurnStarted { turn_id: u64, prompt: String },
    /// One streamed slice of assistant text, in the order it arrived.
    AssistantDelta { turn_id: u64, text: String },
    ToolCall { turn_id: u64, name: String, input: String },
    ToolResult { turn_id: u64, name: String, output: String },
    TurnCompleted { turn_id: u64 },
    /// A turn could not finish: carries the failure reason the agent reported.
    TurnFailed { turn_id: u64, error: String },
    /// The turn was abandoned on request (`Request::Cancel`) instead of failing.
    TurnCancelled { turn_id: u64 },
}

impl Request {
    /// Parse one newline-delimited JSON request line.
    pub fn from_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line)
    }
}

impl Event {
    /// Serialize one event to a single newline-delimited JSON line.
    pub fn to_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips_through_json() {
        let req = Request::StartTurn { prompt: "hello".into() };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(Request::from_line(&line).unwrap(), req);
    }

    #[test]
    fn shutdown_request_round_trips() {
        let line = r#"{"type":"shutdown"}"#;
        assert_eq!(Request::from_line(line).unwrap(), Request::Shutdown);
    }

    #[test]
    fn assistant_delta_round_trips_as_one_line() {
        let event = Event::AssistantDelta { turn_id: 1, text: "hello".into() };
        let line = event.to_line().unwrap();
        assert_eq!(line, r#"{"type":"assistant_delta","turn_id":1,"text":"hello"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }

    #[test]
    fn cancel_request_round_trips() {
        let req = Request::Cancel { turn_id: 7 };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"type":"cancel","turn_id":7}"#);
        assert_eq!(Request::from_line(&line).unwrap(), req);
    }

    #[test]
    fn turn_cancelled_round_trips_as_one_line() {
        let event = Event::TurnCancelled { turn_id: 7 };
        let line = event.to_line().unwrap();
        assert_eq!(line, r#"{"type":"turn_cancelled","turn_id":7}"#);
    }
}
