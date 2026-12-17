//! Minimal HTTP/1.1 client used to talk to an OpenAI-compatible chat endpoint.
//!
//! Only what the turn loop needs: one `POST` with a JSON body and an
//! incremental reader for the streaming response body (server-sent events).
//! Deliberately dependency-free — plain `std::net::TcpStream`, no TLS.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The shared "cancel the in-flight turn" flag: agent-core's stdin reader sets it
/// on `Request::Cancel`, and the streaming reader checks it between socket reads.
pub type CancelFlag = Arc<AtomicBool>;

/// How long one socket read may block before the cancel flag is re-checked.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// Anything that can go wrong while talking to the model endpoint.
#[derive(Debug)]
pub enum HttpError {
    Io(std::io::Error),
    UnsupportedUrl(String),
    Protocol(String),
    /// The turn was cancelled while the response body was still streaming.
    Cancelled,
    Status { code: u16, body: String },
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Io(err) => write!(f, "network error: {err}"),
            HttpError::UnsupportedUrl(msg) => write!(f, "{msg}"),
            HttpError::Protocol(msg) => write!(f, "malformed HTTP response: {msg}"),
            HttpError::Cancelled => write!(f, "turn cancelled"),
            HttpError::Status { code, body } => {
                write!(f, "endpoint returned status {code}: {body}")
            }
        }
    }
}

impl std::error::Error for HttpError {}

impl From<std::io::Error> for HttpError {
    fn from(err: std::io::Error) -> Self {
        HttpError::Io(err)
    }
}

/// Parsed `AGENT_BASE_URL`: host, port and optional path prefix (e.g. `/v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    host: String,
    port: u16,
    prefix: String,
}

impl Endpoint {
    /// Parse a plain `http://host[:port][/prefix]` base URL.
    pub fn parse(base_url: &str) -> Result<Self, HttpError> {
        let rest = base_url.strip_prefix("http://").ok_or_else(|| {
            HttpError::UnsupportedUrl(format!(
                "AGENT_BASE_URL must be a plain http:// URL (no TLS support yet), got {base_url:?}"
            ))
        })?;

        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(HttpError::UnsupportedUrl(format!("missing host in {base_url:?}")));
        }

        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (
                host.to_string(),
                port
                    .parse::<u16>()
                    .map_err(|_| HttpError::UnsupportedUrl(format!("invalid port in {base_url:?}")))?,
            ),
            None => (authority.to_string(), 80),
        };

        Ok(Endpoint { host, port, prefix: path.trim_end_matches('/').to_string() })
    }

    /// Path of the resource to post to, relative to the base URL.
    pub fn resource(&self, suffix: &str) -> String {
        format!("{}{}", self.prefix, suffix)
    }
}

/// How much of the response body is still to come.
enum Framing {
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Exactly `usize` body bytes remain (`Content-Length`).
    Length(usize),
    /// Body ends when the connection closes.
    UntilClose,
}

/// Decoded response body that hands out lines as they arrive.
pub struct SseStream {
    /// The response socket, dropped as soon as the turn is cancelled.
    stream: Option<TcpStream>,
    /// Set by the stdin reader when a turn is cancelled; re-checked between reads.
    cancel: CancelFlag,
    /// Bytes received from the socket that have not been decoded yet.
    raw: Vec<u8>,
    /// Start of the unconsumed region of `raw`.
    raw_start: usize,
    /// Decoded body bytes that have not been handed out yet.
    data: Vec<u8>,
    data_start: usize,
    framing: Framing,
    chunk_remaining: usize,
    in_chunk_data: bool,
    body_received: usize,
    finished: bool,
}

/// POST `body` to `endpoint` + `path` and stream the response body back.
///
/// `api_key` is sent as a bearer token when present. Non-2xx responses are
/// drained and reported as [`HttpError::Status`].
///
/// `cancel` is the shared flag set on `Request::Cancel`: when it is set while the
/// body is still streaming, the response socket is dropped and the read reports
/// [`HttpError::Cancelled`].
pub fn post_stream(
    endpoint: &Endpoint,
    path: &str,
    api_key: Option<&str>,
    cancel: &CancelFlag,
    body: &[u8],
) -> Result<SseStream, HttpError> {
    let mut stream = TcpStream::connect((endpoint.host.as_str(), endpoint.port)).map_err(|err| {
        HttpError::Io(std::io::Error::new(
            err.kind(),
            format!("could not reach {}:{} ({err})", endpoint.host, endpoint.port),
        ))
    })?;

    // Reads never block for longer than `READ_TIMEOUT`, so a stalled endpoint
    // still notices a cancellation promptly.
    stream.set_read_timeout(Some(READ_TIMEOUT))?;

    let mut request = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host}:{port}\r\n\
         Accept: text/event-stream\r\n\
         Content-Type: application/json\r\n",
        path = endpoint.resource(path),
        host = endpoint.host,
        port = endpoint.port,
    );
    if let Some(api_key) = api_key {
        request.push_str(&format!("Authorization: Bearer {api_key}\r\n"));
    }
    request.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));

    stream.write_all(request.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;

    let mut head = SseStream {
        stream: Some(stream),
        cancel: cancel.clone(),
        raw: Vec::new(),
        raw_start: 0,
        data: Vec::new(),
        data_start: 0,
        framing: Framing::UntilClose,
        chunk_remaining: 0,
        in_chunk_data: false,
        body_received: 0,
        finished: false,
    };

    let (status, headers) = head.read_head()?;
    if status >= 400 {
        let mut body = Vec::new();
        head.drain_all(&mut body)?;
        return Err(HttpError::Status {
            code: status,
            body: String::from_utf8_lossy(&body).trim().to_string(),
        });
    }

    head.framing = framing_for(&headers);
    Ok(head)
}

fn framing_for(headers: &HashMap<String, String>) -> Framing {
    if headers.get("transfer-encoding").is_some_and(|value| value.contains("chunked")) {
        return Framing::Chunked;
    }
    if let Some(length) = headers.get("content-length").and_then(|value| value.trim().parse::<usize>().ok())
    {
        return Framing::Length(length);
    }
    Framing::UntilClose
}

impl SseStream {
    /// Next body line without its newline, or `None` once the body is drained.
    pub fn next_line(&mut self) -> Result<Option<String>, HttpError> {
        loop {
            if let Some(offset) = find_byte(&self.data[self.data_start..], b'\n') {
                let end = self.data_start + offset;
                let mut line = String::from_utf8_lossy(&self.data[self.data_start..end]).into_owned();
                if line.ends_with('\r') {
                    line.pop();
                }
                self.data_start = end + 1;
                self.compact_data();
                return Ok(Some(line));
            }
            if self.refill()? {
                continue;
            }
            // Body is exhausted: hand back a trailing partial line if there is one.
            if self.data_start < self.data.len() {
                let line = String::from_utf8_lossy(&self.data[self.data_start..]).into_owned();
                self.data_start = self.data.len();
                return Ok(Some(line));
            }
            self.finished = true;
            return Ok(None);
        }
    }

    /// Read every remaining body line (used to drain error responses).
    fn drain_all(&mut self, out: &mut Vec<u8>) -> Result<(), HttpError> {
        while let Some(line) = self.next_line()? {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
        Ok(())
    }

    /// Read the status line and header block from the socket.
    fn read_head(&mut self) -> Result<(u16, HashMap<String, String>), HttpError> {
        while find_bytes(&self.raw[self.raw_start..], b"\r\n\r\n").is_none() {
            if !self.fill_raw()? {
                return Err(HttpError::Protocol("connection closed before response headers".into()));
            }
        }
        let terminator = find_bytes(&self.raw[self.raw_start..], b"\r\n\r\n").expect("terminator exists");
        let head_end = self.raw_start + terminator;
        let head = String::from_utf8_lossy(&self.raw[self.raw_start..head_end]).into_owned();

        let mut lines = head.lines();
        let status_line = lines
            .next()
            .ok_or_else(|| HttpError::Protocol("empty status line".into()))?;
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| HttpError::Protocol(format!("bad status line: {status_line:?}")))?;

        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }

        self.raw_start = head_end + 4;
        self.compact_raw();
        Ok((code, headers))
    }

    /// Pull more bytes off the socket: `Ok(true)` when bytes arrived, `Ok(false)`
    /// at peer close, `Err` on a real I/O failure.
    fn fill_raw(&mut self) -> Result<bool, HttpError> {
        let mut chunk = [0u8; 8192];
        loop {
            self.check_cancelled()?;

            let result = match self.stream.as_mut() {
                Some(stream) => stream.read(&mut chunk),
                // Already cancelled: the socket is gone.
                None => return Err(HttpError::Cancelled),
            };

            match result {
                Ok(0) => return Ok(false),
                Ok(read) => {
                    self.raw.extend_from_slice(&chunk[..read]);
                    return Ok(true);
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                // Nothing arrived within the read timeout: loop back around and
                // re-check the cancel flag instead of blocking on the endpoint.
                Err(err) if is_timeout(&err) => continue,
                Err(err) => return Err(HttpError::Io(err)),
            }
        }
    }

    /// Drop the response socket once a cancellation was requested.
    fn check_cancelled(&mut self) -> Result<(), HttpError> {
        if self.cancel.load(Ordering::SeqCst) {
            self.stream = None;
            return Err(HttpError::Cancelled);
        }
        Ok(())
    }


    /// Decode more body bytes according to the response framing.
    fn refill(&mut self) -> Result<bool, HttpError> {
        if self.finished {
            return Ok(false);
        }
        match self.framing {
            Framing::Chunked => self.refill_chunked(),
            Framing::Length(total) => self.refill_length(total),
            Framing::UntilClose => self.refill_until_close(),
        }
    }

    fn refill_chunked(&mut self) -> Result<bool, HttpError> {
        loop {
            if self.chunk_remaining == 0 && !self.in_chunk_data {
                let line = match self.read_raw_line()? {
                    Some(line) => line,
                    None => {
                        self.finished = true;
                        return Ok(false);
                    }
                };
                let size = line
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let size = match usize::from_str_radix(&size, 16) {
                    Ok(size) => size,
                    Err(_) => {
                        self.finished = true;
                        eprintln!("agent-core: invalid chunk size {size:?}");
                        return Ok(false);
                    }
                };
                if size == 0 {
                    self.finished = true;
                    return Ok(false);
                }
                self.chunk_remaining = size;
                self.in_chunk_data = true;
                continue;
            }

            let available = self.raw.len() - self.raw_start;
            if available == 0 {
                if !self.fill_raw()? {
                    self.finished = true;
                    return Ok(false);
                }
                continue;
            }

            let take = available.min(self.chunk_remaining);
            self.data.extend_from_slice(&self.raw[self.raw_start..self.raw_start + take]);
            self.raw_start += take;
            self.chunk_remaining -= take;
            self.body_received += take;

            if self.chunk_remaining == 0 {
                // Swallow the CRLF that terminates the chunk data.
                self.in_chunk_data = false;
                self.skip_raw(2)?;
            }
            return Ok(true);
        }
    }

    fn refill_length(&mut self, total: usize) -> Result<bool, HttpError> {
        if self.body_received >= total {
            self.finished = true;
            return Ok(false);
        }
        let available = self.raw.len() - self.raw_start;
        if available == 0 {
            return self.fill_raw();
        }
        let take = available.min(total - self.body_received);
        self.data.extend_from_slice(&self.raw[self.raw_start..self.raw_start + take]);
        self.raw_start += take;
        self.body_received += take;
        if self.body_received >= total {
            self.finished = true;
        }
        Ok(true)
    }

    fn refill_until_close(&mut self) -> Result<bool, HttpError> {
        let available = self.raw.len() - self.raw_start;
        if available == 0 {
            if !self.fill_raw()? {
                self.finished = true;
                return Ok(false);
            }
            return Ok(true);
        }
        self.data.extend_from_slice(&self.raw[self.raw_start..]);
        self.raw_start = self.raw.len();
        self.body_received += available;
        Ok(true)
    }

    /// Read one raw line (chunk sizes), advancing past its newline.
    fn read_raw_line(&mut self) -> Result<Option<String>, HttpError> {
        loop {
            if let Some(offset) = find_byte(&self.raw[self.raw_start..], b'\n') {
                let end = self.raw_start + offset;
                let line = String::from_utf8_lossy(&self.raw[self.raw_start..end]).into_owned();
                self.raw_start = end + 1;
                self.compact_raw();
                return Ok(Some(line.trim_end_matches('\r').to_string()));
            }
            if !self.fill_raw()? {
                if self.raw_start < self.raw.len() {
                    let line = String::from_utf8_lossy(&self.raw[self.raw_start..]).into_owned();
                    self.raw_start = self.raw.len();
                    return Ok(Some(line));
                }
                return Ok(None);
            }
        }
    }

    fn skip_raw(&mut self, count: usize) -> Result<(), HttpError> {
        while self.raw.len() - self.raw_start < count {
            if !self.fill_raw()? {
                break;
            }
        }
        let skip = count.min(self.raw.len() - self.raw_start);
        self.raw_start += skip;
        self.compact_raw();
        Ok(())
    }

    fn compact_raw(&mut self) {
        if self.raw_start > 0 {
            self.raw.drain(..self.raw_start);
            self.raw_start = 0;
        }
    }

    fn compact_data(&mut self) {
        if self.data_start > 4096 {
            self.data.drain(..self.data_start);
            self.data_start = 0;
        }
    }
}

/// Whether a read error just means the socket timed out rather than failed.
fn is_timeout(err: &std::io::Error) -> bool {
    matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().position(|&byte| byte == needle)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(move |&start| &haystack[start..start + needle.len()] == needle)
}

