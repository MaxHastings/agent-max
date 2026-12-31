//! Latest-wins UI snapshots. WebKit evaluation is asynchronous: sending
//! whole transcripts without waiting can retain unbounded Mach IPC buffers.
use serde_json::Value;
use std::time::{Duration, Instant};

const MIN_FRAME: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct PaintMailbox {
    pending: bool,
    in_flight: bool,
    last_sent: Option<Instant>,
    key: Option<(String, Option<String>)>,
    rows: Vec<Value>,
    terminal: Option<String>,
    refresh: bool,
}

impl PaintMailbox {
    pub fn request(&mut self) { self.pending = true; }
    pub fn pending(&self) -> bool { self.pending }
    pub fn begin(&mut self, now: Instant) -> bool {
        if self.in_flight || !self.pending ||
            self.last_sent.is_some_and(|sent| now.saturating_duration_since(sent) < MIN_FRAME) {
            return false;
        }
        self.pending = false;
        self.in_flight = true;
        self.last_sent = Some(now);
        true
    }
    pub fn take_refresh(&mut self) -> bool { std::mem::take(&mut self.refresh) }
    pub fn complete(&mut self, success: bool) {
        self.in_flight = false;
        if !success {
            self.key = None;
            self.rows.clear();
            self.terminal = None;
            self.refresh = true;
            self.pending = true;
        }
    }
    /// Compare actual rendered values, not length-based row signatures.
    /// Retain only the previous frame, never a queue of frames.
    pub fn delta(&mut self, key: (String, Option<String>), rows: Vec<Value>) -> (usize, usize, Vec<Value>) {
        let start = if self.key.as_ref() == Some(&key) {
            self.rows.iter().zip(&rows).take_while(|(a,b)| a == b).count()
        } else { 0 };
        if self.key.as_ref() != Some(&key) { self.terminal = None; }
        let total = rows.len();
        let suffix = rows[start..].to_vec();
        self.key = Some(key);
        self.rows = rows;
        (start,total,suffix)
    }
    pub fn terminal_delta(&mut self, text: &str) -> Option<String> {
        if self.terminal.as_deref() == Some(text) { return None; }
        self.terminal = Some(text.to_owned());
        Some(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn key(id:&str) -> (String,Option<String>) { ("workspace".into(),Some(id.into())) }
    #[test]
    fn stalled_webkit_keeps_only_one_frame_and_one_pending_bit() {
        let mut m=PaintMailbox::default();
        let now=Instant::now();
        m.request(); assert!(m.begin(now));
        for i in 1..20_000 {
            m.request();
            assert!(!m.begin(now+Duration::from_millis(i)));
        }
        assert!(m.pending());
        m.complete(true);
        assert!(m.begin(now+Duration::from_secs(20)));
        assert!(!m.pending());
        m.complete(true);
        assert!(!m.begin(now+Duration::from_secs(21)));
    }
    #[test]
    fn updates_are_throttled_and_latest_row_is_sent() {
        let mut m=PaintMailbox::default();let now=Instant::now();
        m.request();assert!(m.begin(now));
        assert_eq!(m.delta(key("a"),vec![json!("old")]),(0,1,vec![json!("old")]));
        m.complete(true);m.request();
        assert!(!m.begin(now+Duration::from_millis(20)));
        assert!(m.begin(now+MIN_FRAME));
        // A same-length content change must be emitted too.
        assert_eq!(m.delta(key("a"),vec![json!("new")]),(0,1,vec![json!("new")]));
    }
    #[test]
    fn append_unchanged_truncation_and_session_switch() {
        let mut m=PaintMailbox::default();
        let large=Value::String("x".repeat(1024*1024));
        assert_eq!(m.delta(key("a"),vec![large.clone()]).0,0);
        assert_eq!(m.delta(key("a"),vec![large.clone(),json!(1)]),(1,2,vec![json!(1)]));
        assert_eq!(m.delta(key("a"),vec![large.clone(),json!(1)]),(2,2,vec![]));
        assert_eq!(m.delta(key("a"),vec![large.clone()]),(1,1,vec![]));
        assert_eq!(m.delta(key("b"),vec![large.clone()]),(0,1,vec![large]));
    }
    #[test]
    fn bridge_failure_requires_full_refresh_and_terminal_changes_only() {
        let mut m=PaintMailbox::default();
        let now=Instant::now(); m.request(); assert!(m.begin(now));
        m.delta(key("a"),vec![json!(1)]);
        assert_eq!(m.terminal_delta("hi"),Some("hi".into()));
        assert_eq!(m.terminal_delta("hi"),None);
        m.complete(false);assert!(m.pending());assert!(m.take_refresh());
        assert!(m.begin(now+MIN_FRAME));
        assert_eq!(m.delta(key("a"),vec![json!(1)]),(0,1,vec![json!(1)]));
    }
}
