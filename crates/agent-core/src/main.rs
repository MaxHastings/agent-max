//! Agent process: reads NDJSON requests from a stdin reader thread, runs the native
//! turn loop against an OpenAI-compatible endpoint, emits NDJSON events on stdout,
//! and exits cleanly on `Shutdown`. `Cancel` does not travel through the request
//! channel: it raises a shared flag the streaming reader re-checks between socket
//! reads, so a stalled turn can be abandoned while stdin keeps being served.
//!
//! Every emitted event is also mirrored, in the same order, as one NDJSON line per
//! line to `.pi/sessions/<session-id>/events.ndjson` under the workspace root.

use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

mod http;
mod llm;
mod tools;
mod turn;

use crate::http::HttpError;
use llm::ChatClient;
use tools::ToolRegistry;
use protocol::{Event, Request};
use serde_json::Value;
fn main() {
    let mut stdout = io::stdout();
    let mut next_turn_id: u64 = 1;
    // Accumulated conversation history for the whole session: every turn's
    // user prompts, assistant replies, tool calls, and tool results stay in it
    // so later chat-completions requests carry the full context.
    let mut history: Vec<Value> = Vec::new();
    let mut event_log = SessionLog::open();

    // Cancellation never queues behind a running turn: the stdin reader raises
    // this flag and the streaming reader re-checks it between socket reads.
    let cancel = Arc::new(AtomicBool::new(false));
    let (requests, received) = mpsc::channel::<Request>();
    spawn_request_reader(requests, Arc::clone(&cancel));

    // stdin closing ends the reader thread, which drops the sender and ends this loop.
    for request in received {
        match request {
            Request::Shutdown => {
                let _ = stdout.flush();
                return;
            }
            Request::Cancel { turn_id } => {
                // The reader thread raises the flag itself and never forwards a
                // `Cancel`, so this arm only keeps the match exhaustive.
                eprintln!("agent-core: turn {turn_id} already marked cancelled");
            }
            Request::StartTurn { prompt } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                let client = match ChatClient::from_env() {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        continue;
                    }
                };
                let tools = ToolRegistry::new();

                // A stale cancellation must not abort the next turn.
                cancel.store(false, Ordering::SeqCst);

                let outcome = turn::run_turn(
                    turn_id,
                    &prompt,
                    &mut history,
                    &client,
                    &tools,
                    &cancel,
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    }
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        eprintln!("agent-core: turn {turn_id} cancelled");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        // The GUI never sees stderr, so the failure goes on the wire too:
                        // `write_event` mirrors it into the session log like every other event.
                        eprintln!("agent-core: turn {turn_id} failed: {err}");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {}
                }
            }
        }
    }
}

/// Read NDJSON requests from stdin on its own thread so a turn in flight cannot
/// block the next request: `Cancel` raises `cancel`, every other request is
/// forwarded over the channel. Closing stdin ends the thread, which drops the
/// sender and lets the caller's receive loop finish.
fn spawn_request_reader(requests: mpsc::Sender<Request>, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    eprintln!("agent-core: failed to read stdin: {err}");
                    return;
                }
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            match Request::from_line(line) {
                Ok(Request::Cancel { turn_id }) => {
                    eprintln!("agent-core: cancelling turn {turn_id}");
                    cancel.store(true, Ordering::SeqCst);
                }
                Ok(request) => {
                    if requests.send(request).is_err() {
                        return;
                    }
                }
                Err(err) => eprintln!("agent-core: malformed request: {err}"),
            }
        }
    });
}

/// Write one event as a newline-delimited JSON line and flush it immediately,
/// mirroring the same line into the session event log in the same order.
fn write_event(out: &mut impl Write, event_log: &mut SessionLog, event: &Event) -> bool {
    let line = match event.to_line() {
        Ok(line) => line,
        Err(err) => {
            eprintln!("agent-core: failed to serialize event: {err}");
            return false;
        }
    };
    if writeln!(out, "{line}").is_err() || out.flush().is_err() {
        eprintln!("agent-core: failed to write stdout");
        return false;
    }
    event_log.record(&line);
    true
}

/// Append-only NDJSON record of every event the process emits, kept under
/// `.pi/sessions/<session-id>/events.ndjson` beneath the workspace root (the
/// process working directory). Stdout stays authoritative: if the log cannot
/// be opened, or a later append fails, agent-core warns on stderr and
/// continues without it.
struct SessionLog {
    file: Option<std::fs::File>,
}

impl SessionLog {
    /// Mint a session id and create `.pi/sessions/<session-id>/` before the
    /// first turn, opening `events.ndjson` for appending.
    fn open() -> Self {
        let session_id = session_id();
        let dir = std::env::current_dir()
            .ok()
            .map(|root| root.join(".pi").join("sessions").join(&session_id));
        let file = match dir {
            Some(dir) => match std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::File::create(dir.join("events.ndjson")))
            {
                Ok(file) => Some(file),
                Err(err) => {
                    eprintln!("agent-core: session {session_id} event log unavailable: {err}");
                    None
                }
            },
            None => {
                eprintln!("agent-core: session {session_id} event log unavailable: no working directory");
                None
            }
        };
        SessionLog { file }
    }

    /// Append one already-serialized NDJSON line, mirroring stdout.
    fn record(&mut self, line: &str) {
        let file = match self.file.as_mut() {
            Some(file) => file,
            None => return,
        };
        if writeln!(*file, "{line}").is_err() || file.flush().is_err() {
            eprintln!("agent-core: failed to append to the session event log; continuing without it");
            self.file = None;
        }
    }
}

/// Mint one session id: a UTC timestamp with millisecond precision plus the
/// process id, filesystem-safe and distinct per launch.
fn session_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let today = secs.rem_euclid(86_400);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}-{}",
        year,
        month,
        day,
        today / 3600,
        (today / 60) % 60,
        today % 60,
        now.subsec_millis(),
        std::process::id()
    )
}

/// Days since the Unix epoch as (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_from_days_matches_known_utc_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(10_957), (2000, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29)); // leap day
        assert_eq!(civil_from_days(19_783), (2024, 3, 1));
    }

    #[test]
    fn session_id_is_a_utc_stamp_plus_the_pid() {
        let id = session_id();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 4, "expected date-time-millis-pid, got {id:?}");
        assert_eq!(parts[0].len(), 8, "expected a compact UTC date");
        assert_eq!(parts[1].len(), 6, "expected a compact UTC time");
        assert_eq!(parts[2].len(), 3, "expected millisecond precision");
        assert!(parts.iter().all(|part| part.chars().all(|c| c.is_ascii_digit())));
        assert_eq!(parts[3], std::process::id().to_string());
    }
}
