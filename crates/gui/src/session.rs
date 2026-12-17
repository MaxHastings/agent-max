//! The most recent session log under `.pi/sessions/`, replayed into a
//! transcript at launch.
//!
//! `agent-core` resumes the most recent session directory on launch and
//! replays its recorded events into the conversation, but it never echoes
//! them back on stdout. The window reads the same log itself so a relaunch
//! shows what the previous launch recorded — the transcript the agent will
//! continue from.

use std::fs;
use std::path::{Path, PathBuf};

use protocol::Event;

use crate::transcript::Transcript;

/// `.pi/sessions/` beneath `root`, or `None` when there is no such directory.
fn sessions_dir(root: &Path) -> Option<PathBuf> {
    let dir = root.join(".pi").join("sessions");
    dir.is_dir().then_some(dir)
}

/// The name of the most recent session directory under `.pi/sessions/`.
///
/// Session ids begin with a UTC stamp, so the lexicographically greatest
/// directory name is the most recent session — the same rule `agent-core`
/// resumes with.
pub fn latest_session(root: &Path) -> Option<String> {
    latest_session_dir(&sessions_dir(root)?)
}

/// Replay the most recent session's recorded events into `transcript`,
/// oldest line first. Malformed lines are skipped with a warning, mirroring
/// how the agent ignores them.
pub fn replay_latest(root: &Path, transcript: &mut Transcript) {
    let Some(session_id) = latest_session(root) else {
        return;
    };

    let log = sessions_dir(root)
        .expect("a session was found under .pi/sessions")
        .join(&session_id)
        .join("events.ndjson");

    let Ok(contents) = fs::read_to_string(&log) else {
        eprintln!("gui: failed to read the session event log {}: replaying nothing", log.display());
        return;
    };

    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match serde_json::from_str::<Event>(trimmed) {
            Ok(event) => transcript.apply(&event),
            Err(err) => eprintln!("gui: ignoring malformed session line {trimmed:?}: {err}"),
        }
    }
}

/// Name of the most recent session directory under `sessions_dir`.
fn latest_session_dir(sessions_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(sessions_dir).ok()?;
    let mut latest: Option<String> = None;

    for entry in entries.flatten() {
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_dir {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        if latest.as_deref().is_none_or(|current| name.as_str() > current) {
            latest = Some(name);
        }
    }

    latest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Row;

    /// A scratch workspace root under the temp dir, removed when the test ends.
    struct ScratchRoot(PathBuf);

    impl ScratchRoot {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("gui-session-{}-{}", std::process::id(), name));
            fs::create_dir_all(&root).expect("failed to create the scratch root");
            ScratchRoot(root)
        }

        /// Record one session directory with its event log.
        fn record(&self, session_id: &str, lines: &[&str]) {
            let dir = self.0.join(".pi").join("sessions").join(session_id);
            fs::create_dir_all(&dir).expect("failed to create the session directory");
            fs::write(dir.join("events.ndjson"), lines.join("\n")).expect("failed to write the log");
        }
    }

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replay_shows_the_most_recent_session_only() {
        let scratch = ScratchRoot::new("recent");
        scratch.record(
            "20260101-000000-000-1",
            &[r#"{"type":"turn_started","turn_id":9,"prompt":"stale"}"#],
        );
        scratch.record(
            "20260102-000000-000-1",
            &[
                r#"{"type":"turn_started","turn_id":1,"prompt":"write a note"}"#,
                r#"{"type":"tool_call","turn_id":1,"call_id":"call_1","name":"write","input":"{}"}"#,
                r#"{"type":"tool_result","turn_id":1,"call_id":"call_1","name":"write","output":"ok"}"#,
                r#"{"type":"assistant_delta","turn_id":1,"text":"Hel"}"#,
                r#"{"type":"assistant_delta","turn_id":1,"text":"lo"}"#,
                r#"{"type":"turn_completed","turn_id":1}"#,
            ],
        );

        let mut transcript = Transcript::default();
        replay_latest(&scratch.0, &mut transcript);

        assert_eq!(
            transcript.rows(),
            [
                Row::Prompt("write a note".to_string()),
                Row::ToolCall { name: "write".to_string(), input: "{}".to_string() },
                Row::ToolResult { name: "write".to_string(), output: "ok".to_string() },
                Row::Assistant("Hello".to_string()),
            ]
        );
    }

    #[test]
    fn replay_without_a_session_directory_is_empty() {
        let scratch = ScratchRoot::new("empty");

        let mut transcript = Transcript::default();
        replay_latest(&scratch.0, &mut transcript);

        assert!(transcript.rows().is_empty(), "a workspace with no sessions replays nothing");
    }

    #[test]
    fn malformed_session_lines_are_skipped() {
        let scratch = ScratchRoot::new("malformed");
        scratch.record(
            "20260101-000000-000-1",
            &["not json", r#"{"type":"turn_started","turn_id":1,"prompt":"hi"}"#, ""],
        );

        let mut transcript = Transcript::default();
        replay_latest(&scratch.0, &mut transcript);

        assert_eq!(transcript.rows(), [Row::Prompt("hi".to_string())]);
    }
}
