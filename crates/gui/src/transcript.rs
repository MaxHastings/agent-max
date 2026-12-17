//! The transcript the window renders: one row per prompt, streamed assistant
//! text, each tool call or result, any task proposal, the provider settings the agent resolved,
//! and any turn that failed.

use protocol::Event;

/// One visible line group of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// The prompt the agent started a turn with.
    Prompt(String),
    /// Assistant text, grown by appending every [`Event::AssistantDelta`].
    Assistant(String),
    /// A tool the agent asked to run, with its raw arguments.
    ToolCall { name: String, input: String },
    /// What that tool returned.
    ToolResult { name: String, output: String },
    /// A turn that could not finish, with the agent's failure reason.
    Failure { error: String },
    /// A turn abandoned on request (`turn_cancelled`), distinct from a failure.
    Cancelled,
    /// A task the model proposed, shown with Accept/Decline buttons.
    Proposal { title: String, description: String },
    /// The workspace's saved direction, reported by the agent at launch and after
    /// the operator sets a new one.
    Direction(String),
    /// The provider settings the agent resolved: the endpoint and model its turns drive,
    /// reported at launch and after the operator saves new ones.
    Config { base_url: String, model: String },
}

/// Rows accumulated from the agent's events, in arrival order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    rows: Vec<Row>,
}

impl Transcript {
    /// Fold one agent event into the transcript.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::TurnStarted { prompt, .. } => self.rows.push(Row::Prompt(prompt.clone())),

            Event::AssistantDelta { text, .. } => match self.rows.last_mut() {
                // Keep streaming one assistant message in a single row.
                Some(Row::Assistant(current)) => current.push_str(text),
                _ => self.rows.push(Row::Assistant(text.clone())),
            },

            Event::ToolCall { name, input, .. } => {
                self.rows.push(Row::ToolCall { name: name.clone(), input: input.clone() });
            }

            Event::ToolResult { name, output, .. } => {
                self.rows.push(Row::ToolResult { name: name.clone(), output: output.clone() });
            }

            // The approval question itself is the window's Allow/Deny dialog: the
            // transcript already shows the tool call it asks about.
            Event::ApprovalRequest { .. } => {},

            // The proposal gets its own row, then the window's Accept/Decline dialog.
            Event::Proposal { title, description, .. } => self.rows.push(Row::Proposal {
                title: title.clone(),
                description: description.clone(),
            }),

            // The saved direction gets its own row so the window shows the direction
            // every turn works under.
            Event::Direction { text, .. } => self.rows.push(Row::Direction(text.clone())),

            // The changed-files report is the window's status line, not a row.
            Event::FilesChanged { .. } => {},

            Event::TurnCompleted { .. } => {}

            // A session switch carries nothing to show: the window clears the
            // transcript itself when it sees this event.
            Event::SessionStarted { .. } => {}

            // The provider report gets its own row so the window shows the endpoint and
            // model its turns are driving, both at launch and after a save.
            Event::Config { base_url, model, .. } => self.rows.push(Row::Config {
                base_url: base_url.clone(),
                model: model.clone(),
            }),

            // Its own row: a failure must not fold into surrounding assistant text.
            Event::TurnFailed { error, .. } => self.rows.push(Row::Failure { error: error.clone() }),

            // Its own row too: a cancellation is not a failure.
            Event::TurnCancelled { .. } => self.rows.push(Row::Cancelled),
        }
    }

    /// The rows so far, oldest first.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_deltas_append_to_one_row_in_order() {
        let mut transcript = Transcript::default();

        for text in ["Hel", "lo, ", "world"] {
            transcript.apply(&Event::AssistantDelta { turn_id: 1, text: text.to_string() });
        }

        assert_eq!(transcript.rows(), [Row::Assistant("Hello, world".to_string())]);
    }

    #[test]
    fn tool_rows_are_separate_and_later_text_starts_a_new_row() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "write a note".to_string() });
        transcript.apply(&Event::ToolCall {
            turn_id: 1,
            call_id: "call_read_1".to_string(),
            name: "write".to_string(),
            input: r#"{"path":"notes.txt"}"#.to_string(),
        });
        transcript.apply(&Event::ToolResult {
            turn_id: 1,
            call_id: "call_read_1".to_string(),
            name: "write".to_string(),
            output: "wrote 16 bytes".to_string(),
        });
        transcript.apply(&Event::AssistantDelta { turn_id: 1, text: "done".to_string() });
        transcript.apply(&Event::TurnCompleted { turn_id: 1 });

        assert_eq!(
            transcript.rows(),
            [
                Row::Prompt("write a note".to_string()),
                Row::ToolCall { name: "write".to_string(), input: r#"{"path":"notes.txt"}"#.to_string() },
                Row::ToolResult { name: "write".to_string(), output: "wrote 16 bytes".to_string() },
                Row::Assistant("done".to_string()),
            ]
        );
    }

    #[test]
    fn a_failed_turn_shows_its_own_error_row() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "write a note".to_string() });
        transcript.apply(&Event::AssistantDelta { turn_id: 1, text: "starting".to_string() });
        transcript.apply(&Event::TurnFailed { turn_id: 1, error: "endpoint returned status 500".to_string() });

        // The failure is its own row, after the streamed text and the prompt.
        assert_eq!(
            transcript.rows(),
            [
                Row::Prompt("write a note".to_string()),
                Row::Assistant("starting".to_string()),
                Row::Failure { error: "endpoint returned status 500".to_string() },
            ]
        );

        // A later turn's text starts a fresh row instead of joining anything.
        transcript.apply(&Event::AssistantDelta { turn_id: 2, text: "next turn".to_string() });
        assert_eq!(transcript.rows().last().unwrap(), &Row::Assistant("next turn".to_string()));
    }

    #[test]
    fn a_cancelled_turn_gets_its_own_row_not_a_failure() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "long answer".to_string() });
        transcript.apply(&Event::AssistantDelta { turn_id: 1, text: "thinking".to_string() });
        transcript.apply(&Event::TurnCancelled { turn_id: 1 });

        assert_eq!(
            transcript.rows(),
            [
                Row::Prompt("long answer".to_string()),
                Row::Assistant("thinking".to_string()),
                Row::Cancelled,
            ]
        );

        // A later turn still streams into a fresh row.
        transcript.apply(&Event::AssistantDelta { turn_id: 2, text: "next turn".to_string() });
        assert_eq!(transcript.rows().last().unwrap(), &Row::Assistant("next turn".to_string()));
    }

    #[test]
    fn a_saved_direction_gets_its_own_row() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::Direction { text: "keep the rewrite minimal".to_string() });
        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "hello".to_string() });

        assert_eq!(
            transcript.rows(),
            [Row::Direction("keep the rewrite minimal".to_string()), Row::Prompt("hello".to_string())]
        );
    }

    #[test]
    fn the_provider_report_gets_its_own_row() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::Config {
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            model: "strata-local".to_string(),
        });
        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "hello".to_string() });

        assert_eq!(
            transcript.rows(),
            [
                Row::Config {
                    base_url: "http://127.0.0.1:8080/v1".to_string(),
                    model: "strata-local".to_string(),
                },
                Row::Prompt("hello".to_string()),
            ]
        );
    }
}
