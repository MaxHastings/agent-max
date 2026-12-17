//! The windowed GUI: an iced transcript fed by the `agent-core` child process.

use std::thread;

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Element, Length, Subscription, Task};

use gui::{agent, transcript};
use protocol::Event;

fn main() -> iced::Result {
    iced::application(State::default, update, view)
        .title("Pi agent")
        .window_size(iced::Size::new(760.0, 560.0))
        .centered()
        .exit_on_close_request(false)
        .subscription(subscriptions)
        .run()
}

/// What the window shows and what has been typed but not submitted yet.
#[derive(Debug, Clone, Default)]
struct State {
    transcript: transcript::Transcript,
    prompt: String,
    /// The turn currently streaming, if any: what Escape cancels.
    active_turn: Option<u64>,
    agent: Option<agent::Agent>,
    status: Option<String>,
}

/// Everything the window reacts to.
#[derive(Debug, Clone)]
enum Message {
    /// The agent child process is up and ready for requests.
    AgentReady(agent::Agent),
    /// One agent event, forwarded in arrival order.
    AgentEvent(Event),
    /// Something worth showing that is not protocol traffic.
    AgentNote(String),
    /// The prompt draft changed.
    PromptChanged(String),
    /// Enter was pressed in the prompt field.
    Submit,
    /// "New chat" was pressed: ask the agent for a fresh session.
    NewChat,
    /// Escape was pressed: abandon the turn the agent is streaming.
    CancelTurn,
    /// The window is going away: shut the agent down, then exit.
    WindowClosed,
}

fn update(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::AgentReady(handle) => state.agent = Some(handle),

        Message::AgentEvent(event) => track_turn(state, &event),

        // Escape abandons the in-flight turn; the agent answers `turn_cancelled`.
        Message::CancelTurn => {
            if let (Some(handle), Some(turn_id)) = (state.agent.as_ref(), state.active_turn) {
                handle.cancel(turn_id);
            }
        }

        Message::AgentNote(note) => state.status = Some(note),

        Message::PromptChanged(value) => state.prompt = value,

        Message::Submit => {
            let prompt = state.prompt.trim().to_string();
            if prompt.is_empty() {
                return Task::none();
            }

            match state.agent.clone() {
                Some(handle) => {
                    handle.start_turn(&prompt);
                    state.prompt.clear();
                }
                None => state.status = Some("the agent process is not running".to_string()),
            }
        }

        // A new chat asks the agent for a fresh session; the window clears itself
        // when the agent answers `session_started`, so the old transcript stays
        // visible until the switch actually lands.
        Message::NewChat => match state.agent.clone() {
            Some(handle) => handle.new_session(),
            None => state.status = Some("the agent process is not running".to_string()),
        }

        Message::WindowClosed => {
            if let Some(handle) = state.agent.as_ref() {
                handle.shutdown();
            }
            return iced::exit();
        }
    }

    Task::none()
}

/// Fold one agent event into the transcript, keeping track of the turn that is
/// streaming so Escape knows what to cancel, and clearing the window when the agent
/// reports a session switch.
fn track_turn(state: &mut State, event: &Event) {
    match event {
        // A fresh session starts an empty window: nothing from the session being
        // switched away from is still showing, and no turn of that session is live.
        Event::SessionStarted { .. } => {
            state.transcript = transcript::Transcript::default();
            state.active_turn = None;
        }

        Event::TurnStarted { turn_id, .. } => state.active_turn = Some(*turn_id),
        Event::TurnCompleted { turn_id, .. }
        | Event::TurnFailed { turn_id, .. }
        | Event::TurnCancelled { turn_id, .. } => {
            state.active_turn = state.active_turn.filter(|active| active != turn_id);
        }
        _ => {}
    }

    state.transcript.apply(event);
}

fn view(state: &State) -> Element<'_, Message> {
    let rows: Vec<Element<'_, Message>> = state.transcript.rows().iter().map(transcript_row).collect();

    let history = container(scrollable(column(rows).spacing(8)).height(Length::Fill))
        .padding(16)
        .width(Length::Fill);

    // The prompt field and the switch that abandons it sit side by side, so the
    // button never competes with the transcript for room.
    let input = container(
        row![
            text_input("Ask the agent…", &state.prompt)
                .on_input(Message::PromptChanged)
                .on_submit(Message::Submit)
                .padding(10)
                .width(Length::Fill),
            button("New chat")
                .on_press(Message::NewChat)
                .padding(10),
        ]
        .spacing(8)
    )
    .padding(12)
    .width(Length::Fill);

    let mut body = column![history, input];

    if let Some(status) = &state.status {
        body = body.push(container(text(status.clone())).padding(12).width(Length::Fill));
    }

    container(body).width(Length::Fill).height(Length::Fill).into()
}

/// One transcript row as a widget.
fn transcript_row(row: &transcript::Row) -> Element<'_, Message> {
    match row {
        transcript::Row::Prompt(prompt) => text(format!("» {prompt}")).into(),
        transcript::Row::Assistant(reply) => text(reply.clone()).into(),
        transcript::Row::ToolCall { name, input } => {
            text(format!("tool_call {name} {input}")).into()
        }
        transcript::Row::ToolResult { name, output } => {
            text(format!("tool_result {name} {output}")).into()
        }
        transcript::Row::Failure { error } => text(format!("turn_failed {error}")).into(),
        transcript::Row::Cancelled => text("turn_cancelled").into()
    }
}

/// The agent worker plus the window events that mean "leave".
fn subscriptions(_state: &State) -> Subscription<Message> {
    Subscription::batch([Subscription::run(agent_worker), iced::event::listen_with(window_message)])
}

/// Turns window events into messages.
fn window_message(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        }) => Some(Message::CancelTurn),
        iced::Event::Window(iced::window::Event::CloseRequested)
        | iced::Event::Window(iced::window::Event::Closed) => Some(Message::WindowClosed),
        _ => None,
    }
}

/// Spawns the agent child process and forwards what it reports.
fn agent_worker() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(64, async move |mut out| {
        use iced::futures::{SinkExt, StreamExt};

        let (sender, mut receiver) = iced::futures::channel::mpsc::unbounded::<Message>();
        let (updates, received) = std::sync::mpsc::channel::<agent::Update>();

        let binary = match agent::resolve_binary() {
            Some(path) => path,
            None => {
                let _ = out.send(Message::AgentNote(agent::MISSING_BINARY.to_string())).await;
                return;
            }
        };

        match agent::start(&binary, updates) {
            Ok(handle) => {
                if out.send(Message::AgentReady(handle)).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = out.send(Message::AgentNote(error)).await;
                return;
            }
        }

        thread::spawn(move || {
            for update in received {
                let message = match update {
                    agent::Update::Event(event) => Message::AgentEvent(event),
                    agent::Update::Exited(status) => Message::AgentNote(format!("agent exited: {status}")),
                    agent::Update::Failed(message) => Message::AgentNote(message),
                };

                if sender.unbounded_send(message).is_err() {
                    return;
                }
            }
        });

        while let Some(message) = receiver.next().await {
            if out.send(message).await.is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One key press, enough for `window_message` to look at.
    fn key_press(key: iced::keyboard::Key) -> iced::Event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: iced::keyboard::key::Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::NONE,
            text: None,
            repeat: false,
        })
    }

    #[test]
    fn escape_becomes_a_cancel_turn_message() {
        let escape = key_press(iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape));
        let message = window_message(escape, iced::event::Status::Ignored, iced::window::Id::unique());
        assert!(matches!(message, Some(Message::CancelTurn)), "Escape should cancel the turn, got {message:?}");

        // Any other key leaves the running turn alone.
        let other = key_press(iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter));
        assert!(window_message(other, iced::event::Status::Ignored, iced::window::Id::unique()).is_none());
    }

    #[test]
    fn a_session_switch_clears_the_window_and_its_live_turn() {
        let mut state = State::default();

        // The previous session leaves a prompt row and a turn it never finished.
        track_turn(&mut state, &Event::TurnStarted { turn_id: 4, prompt: "old session".to_string() });
        assert_eq!(state.transcript.rows().len(), 1);
        assert_eq!(state.active_turn, Some(4));

        track_turn(&mut state, &Event::SessionStarted { session_id: "fresh".to_string() });

        assert!(state.transcript.rows().is_empty(), "a new session should show an empty transcript");
        assert_eq!(state.active_turn, None, "the previous session's turn is no longer live");
}
}
