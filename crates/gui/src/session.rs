//! The session logs under `.pi/sessions/`: listing them for the window's thread
//! sidebar, and replaying one chosen session into a transcript.
//!
//! `agent-core` resumes the most recent session directory on launch and
//! replays its recorded events into the conversation, but it never echoes
//! them back on stdout. The window reads the same log itself so a relaunch
//! shows what the previous launch recorded — the transcript the agent will
//! continue from.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use protocol::Event;

use crate::transcript::Transcript;

/// One thread entry for the sidebar: its session id plus a human-readable title derived from
/// the first prompt in its event log (or a compact timestamp fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
}

/// List every session under `.pi/sessions/` newest first, with readable titles.
pub fn list_session_summaries(root: &Path) -> Vec<SessionSummary> {
    list_sessions(root)
        .into_iter()
        .map(|id| {
            let title = session_title(root, &id);
            SessionSummary { id, title }
        })
        .collect()
}

/// Keep display names separate from the immutable provider conversation.
pub fn rename_session(root: &Path, id: &str, title: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let title = title.trim();
    if title.chars().any(char::is_control) || title.chars().count() > 120
        || !list_sessions(root).iter().any(|s| s == id)
    {
        return Err(Error::new(ErrorKind::InvalidInput, "Invalid thread or title"));
    }
    let dir = protocol::desk::sessions(root).join(id);
    if !dir.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(Error::new(ErrorKind::InvalidInput, "Invalid session path"));
    }
    let path = dir.join("title.txt");
    if title.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let tmp = dir.join(format!(".title-{}", std::process::id()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    use std::io::Write;
    let result = file.write_all(title.as_bytes()).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}

/// Derive a short, readable title from the first `turn_started` event in `session_id`'s log.
/// Reads line-by-line and stops on the first match so large logs open in under a millisecond.
pub fn session_title(root: &Path, session_id: &str) -> String {
    if let Some(dir) = sessions_dir(root) {
        let title = dir.join(session_id).join("title.txt");
        if title.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= 480) {
            if let Ok(custom) = fs::read_to_string(title) {
                if !custom.trim().is_empty() { return custom.trim().to_owned(); }
            }
        }
        let log_path = dir.join(session_id).join("events.ndjson");
        if let Ok(file) = fs::File::open(log_path) {
            let reader = BufReader::new(file);
            for line in reader.lines().take(200).flatten() {
                let trimmed = line.trim();
                if trimmed.is_empty() || !trimmed.contains("\"turn_started\"") {
                    continue;
                }
                if let Ok(Event::TurnStarted { prompt, .. }) = serde_json::from_str::<Event>(trimmed) {
                    let clean = summarize_prompt(&prompt);
                    if !clean.is_empty() {
                        return clean;
                    }
                }
            }
        }
    }
    short_session_label(session_id)
}

fn summarize_prompt(prompt: &str) -> String {
    let first_line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    // Internal discovery instructions are harness boilerplate, not user-authored
    // thread names. Give every generated flow a concise label instead of exposing
    // its first instructions in the sidebar.
    let internal_title = [
        ("Build the next step for this workspace.", "Build · next step"),
        ("Maintain this workspace.", "Maintain · review"),
        ("Run the auto direction loop", "Auto · direction loop"),
        ("Read PROJECT_DIRECTION.md. The roadmap has no CURRENT milestone.", "Build · roadmap decision"),
        ("Given the same context, suggest one different next step", "Suggest another step"),
        ("Inspect this interrupted task read-only.", "Recover · interrupted task"),
        ("Decisions:", "Decision · follow-up"),
        ("Roadmap decision:", "Decision · roadmap"),
        ("Dig deeper on this decision", "Decision · dig deeper"),
        ("The operator delegates these product choices:", "Decision · let agent decide"),
        ("The existing PROJECT_DIRECTION.md has no canonical roadmap", "Build · roadmap decision"),
        ("Choose the cleanest reversible option", "Decision · let agent decide"),
        ("Choose the cleanest, most reversible option", "Decision · let agent decide"),
    ]
    .into_iter()
    .find_map(|(prefix, title)| first_line.starts_with(prefix).then_some(title));
    if let Some(title) = internal_title {
        return title.to_string();
    }
    let normalized: String = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let truncated: String = chars.by_ref().take(46).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn short_session_label(session_id: &str) -> String {
    // Format `20261217-183516-310-30260` → `Dec 17 · 18:35` when recognizable.
    let bytes = session_id.as_bytes();
    if bytes.len() >= 15 && bytes[8] == b'-' {
        let month = match &session_id[4..6] {
            "01" => "Jan", "02" => "Feb", "03" => "Mar", "04" => "Apr",
            "05" => "May", "06" => "Jun", "07" => "Jul", "08" => "Aug",
            "09" => "Sep", "10" => "Oct", "11" => "Nov", "12" => "Dec",
            _ => "",
        };
        if !month.is_empty() {
            let day = session_id[6..8].trim_start_matches('0');
            return format!("{month} {day} · {}:{}", &session_id[9..11], &session_id[11..13]);
        }
    }
    session_id.to_string()
}

/// `.pi/sessions/` beneath `root`, or `None` when there is no such directory.
fn sessions_dir(root: &Path) -> Option<PathBuf> {
    let dir = protocol::desk::sessions(root);
    dir.is_dir().then_some(dir)
}

/// Append a receipt to the current Desk session. Approval is durably recorded
/// before any effect, so a crash never silently replays an already accepted card.
pub fn append_desk_event(root: &Path, session_id: &str, event: &Event) -> std::io::Result<()> {
    use std::io::{Error, Read, Seek, SeekFrom, Write};
    if !protocol::desk::is_desk(root) || !list_sessions(root).iter().any(|id| id == session_id) {
        return Err(Error::other("Invalid Desk session"));
    }
    let dir = protocol::desk::sessions(root).join(session_id).canonicalize()?;
    if !dir.starts_with(protocol::desk::sessions(root).canonicalize()?) {
        return Err(Error::other("Desk session escaped its root"));
    }
    let path = dir.join("events.ndjson");
    if !path.symlink_metadata()?.is_file() { return Err(Error::other("Invalid Desk session log")); }
    let mut file = fs::OpenOptions::new().read(true).append(true).open(path)?;
    let separator=if file.metadata()?.len()>0{
        file.seek(SeekFrom::End(-1))?;let mut last=[0];file.read_exact(&mut last)?;
        if last[0]==b'\n'{""}else{"\n"}
    }else{""};
    file.write_all(format!("{separator}{}\n", event.to_line().map_err(Error::other)?).as_bytes())?;
    file.sync_data()
}

/// Read the exact local session events, rejecting invalid session paths.
pub fn session_events(root:&Path,session_id:&str)->Option<Vec<Event>>{read_session_events(root,session_id,false)}
pub fn strict_session_events(root:&Path,session_id:&str)->Option<Vec<Event>>{read_session_events(root,session_id,true)}
fn read_session_events(root:&Path,session_id:&str,strict:bool)->Option<Vec<Event>>{
    if !list_sessions(root).iter().any(|id|id==session_id){return None;}
    let base=protocol::desk::sessions(root).canonicalize().ok()?;
    let dir=base.join(session_id).canonicalize().ok()?;
    if !dir.starts_with(&base){return None;}
    let file=dir.join("events.ndjson");
    if !file.symlink_metadata().ok()?.is_file(){return None;}
    let text=fs::read_to_string(file).ok()?;
    if strict{text.lines().map(|line|serde_json::from_str::<Event>(line).ok()).collect()}
    else{Some(text.lines().filter_map(|line|serde_json::from_str::<Event>(line).ok()).collect())}
}

pub fn append_job_outcome_once(root:&Path,session_id:&str,id:&str,message:&str,model_receipt:&str,artifacts:Option<protocol::evidence::RecordedArtifacts>,saved_check_error:Option<&str>)->std::io::Result<bool>{
    let _lease=protocol::lease::acquire_named(root,"desk-outcome.lock")?;
    let events=strict_session_events(root,session_id).ok_or_else(||std::io::Error::other("Originating Desk session unavailable or malformed"))?;
    if events.iter().any(|e|matches!(e,Event::DeskJobOutcome{proposal_id,..} if proposal_id==id)){return Ok(false);}
    append_desk_event(root,session_id,&Event::DeskJobOutcome{proposal_id:id.into(),message:message.into(),model_receipt:model_receipt.into(),artifacts,saved_check_error:saved_check_error.map(str::to_owned)})?;
    Ok(true)
}

/// The name of the most recent session directory under `.pi/sessions/`.
///
/// Session ids begin with a UTC stamp, so the lexicographically greatest
/// directory name is the most recent session — the same rule `agent-core`
/// resumes with.
pub fn latest_session(root: &Path) -> Option<String> {
    latest_session_dir(&sessions_dir(root)?)
}

/// The names of every session directory under `.pi/sessions/`, newest first.
///
/// Session ids begin with a UTC stamp, so sorting the directory names and reversing
/// them puts the most recent session on top — the sidebar's listing order.
pub fn list_sessions(root: &Path) -> Vec<String> {
    let Some(dir) = sessions_dir(root) else {
        return Vec::new();
    };

    let mut names: Vec<String> = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.reverse();
    names
}

/// Replay the most recent session's recorded events into `transcript`.
pub fn replay_latest(root: &Path, transcript: &mut Transcript) {
    let Some(session_id) = latest_session(root) else {
        return;
    };
    replay_session(root, &session_id, transcript);
}

/// Replay one chosen session's recorded events into `transcript`, oldest line
/// first. Malformed lines are skipped with a warning, mirroring how the agent
/// ignores them. An unknown session id replays nothing.
pub fn replay_session(root: &Path, session_id: &str, transcript: &mut Transcript) {
    let Some(log) = sessions_dir(root).map(|dir| dir.join(session_id).join("events.ndjson")) else {
        return;
    };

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
    fn terminal_outcome_retry_recovers_exactly_once_after_malformed_session(){
        let scratch=ScratchRoot::new("outcome-retry");
        // HOME is process-global; run actual append in a child test process
        // with an isolated Desk, rather than altering parallel test settings.
        if std::env::var_os("MAX_TEST_OUTCOME_HOME").is_none(){
            let status=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","session::tests::terminal_outcome_retry_recovers_exactly_once_after_malformed_session"])
                .env("HOME",&scratch.0).env("MAX_TEST_OUTCOME_HOME","1").status().unwrap();
            assert!(status.success());return;
        }
        let root=protocol::desk::root().unwrap();
        let dir=root.join("sessions/desk");
        fs::create_dir_all(&dir).unwrap();let log=dir.join("events.ndjson");
        let start=Event::TurnCompleted{turn_id:7}.to_line().unwrap();
        let corrupted=format!("{start}\n{{incomplete");
        fs::write(&log,&corrupted).unwrap();
        assert!(append_job_outcome_once(&root,"desk","job-7","Actual check failed","failed",None,None).is_err());
        assert_eq!(fs::read_to_string(&log).unwrap(),corrupted);
        fs::write(&log,&start).unwrap(); // repair complete event, no terminal newline
        assert!(append_job_outcome_once(&root,"desk","job-7","Actual check failed","failed",None,None).unwrap());
        assert!(!append_job_outcome_once(&root,"desk","job-7","Actual check failed","failed",None,None).unwrap());
        let events=strict_session_events(&root,"desk").unwrap();
        assert_eq!(events.len(),2);
        assert!(matches!(&events[1],Event::DeskJobOutcome{proposal_id,message,..}if proposal_id=="job-7"&&message=="Actual check failed"));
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
    fn replay_session_renders_the_chosen_session_not_the_latest() {
        let scratch = ScratchRoot::new("chosen");
        scratch.record(
            "20260101-000000-000-1",
            &[
                r#"{"type":"turn_started","turn_id":1,"prompt":"older thread"}"#,
                r#"{"type":"assistant_delta","turn_id":1,"text":"older reply"}"#,
                r#"{"type":"turn_completed","turn_id":1}"#,
            ],
        );
        scratch.record(
            "20260102-000000-000-1",
            &[
                r#"{"type":"turn_started","turn_id":1,"prompt":"newer thread"}"#,
                r#"{"type":"assistant_delta","turn_id":1,"text":"newer reply"}"#,
                r#"{"type":"turn_completed","turn_id":1}"#,
            ],
        );

        let mut transcript = Transcript::default();
        replay_session(&scratch.0, "20260101-000000-000-1", &mut transcript);

        // The chosen older session's own rows — not the most recent session's.
        assert_eq!(
            transcript.rows(),
            [Row::Prompt("older thread".to_string()), Row::Assistant("older reply".to_string())]
        );

        // An unknown session id replays nothing at all.
        transcript.apply(&Event::TurnStarted { turn_id: 2, prompt: "live turn".to_string() });
        replay_session(&scratch.0, "20269999-000000-000-9", &mut transcript);
        assert_eq!(transcript.rows().last().unwrap(), &Row::Prompt("live turn".to_string()));
    }

    #[test]
    fn internal_discovery_prompts_never_become_thread_titles() {
        let cases = [
            (crate::build::prompt(None), "Build · next step"),
            (crate::maintain::prompt(None), "Maintain · review"),
            (crate::auto::prompt(None), "Auto · direction loop"),
            (
                "Read PROJECT_DIRECTION.md. The roadmap has no CURRENT milestone. Preserve all prior milestones. Ask the operator via a Decision block how to resume or extend it before proposing implementation.".to_string(),
                "Build · roadmap decision",
            ),
            (
                "Given the same context, suggest one different next step via propose_task (only ONE call), or output a Decision block if a major one-way-door choice is unsettled. Do not write to the workspace and do not run commands.".to_string(),
                "Suggest another step",
            ),
            (
                "Inspect this interrupted task read-only. Check current files first. Previous actions may already have succeeded. Do not repeat them. Propose only remaining work for explicit approval. Ask if uncertain.".to_string(),
                "Recover · interrupted task",
            ),
            (crate::decision::format_decision_reply(&[("Where?".into(), "Here".into())]), "Decision · follow-up"),
            ("Roadmap decision: legacy decision → Three stages".into(), "Decision · roadmap"),
            (crate::decision::dig_deeper_prompt("Where should this live?"), "Decision · dig deeper"),
            (crate::decision::let_pi_decide_prompt(&[]), "Decision · let agent decide"),
            (crate::decision::let_pi_decide_prompt(&["Where?".into()]), "Decision · let agent decide"),
        ];
        for (prompt, expected) in cases {
            assert_eq!(summarize_prompt(&prompt), expected, "prompt leaked: {prompt}");
        }

        assert_eq!(summarize_prompt("Review sample.rs"), "Review sample.rs");
        assert_eq!(summarize_prompt("Build the roadmap with my team"), "Build the roadmap with my team");
    }

    #[test]
    fn thread_names_are_persistent_resettable_and_scoped() {
        let scratch = ScratchRoot::new("rename");
        scratch.record("thread", &[r#"{"type":"turn_started","turn_id":1,"prompt":"Original"}"#]);
        assert!(rename_session(&scratch.0, "../thread", "escape").is_err());
        rename_session(&scratch.0, "thread", "  日本語 & <tests>  ").unwrap();
        assert_eq!(list_session_summaries(&scratch.0)[0].title, "日本語 & <tests>");
        rename_session(&scratch.0, "thread", "").unwrap();
        assert_eq!(session_title(&scratch.0, "thread"), "Original");
    }

    #[test]
    fn list_sessions_puts_the_newest_session_first() {
        let scratch = ScratchRoot::new("listed");
        scratch.record(
            "20260101-000000-000-1",
            &[r#"{"type":"turn_started","turn_id":1,"prompt":"older"}"#],
        );
        scratch.record(
            "20260102-000000-000-1",
            &[r#"{"type":"turn_started","turn_id":1,"prompt":"newer"}"#],
        );

        assert_eq!(list_sessions(&scratch.0), ["20260102-000000-000-1", "20260101-000000-000-1"]);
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
