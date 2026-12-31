//! HTTP client used to talk to an OpenAI-compatible chat endpoint.
//!
//! `reqwest` owns the transport — connection setup, TLS (rustls) and transfer
//! framing — so this module keeps only what the turn loop needs on top of it:
//! one `POST` with a JSON body, the cancel flag re-checked between body reads,
//! and an incremental reader for the server-sent event lines.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Error as ReqwestError};
use tokio::runtime::Runtime;
use tokio::time::timeout;

/// The shared "cancel the in-flight turn" flag: agent-core's stdin reader sets it
/// on `Request::Cancel`, and the streaming reader checks it between body reads.
pub type CancelFlag = Arc<AtomicBool>;

/// How long one body read may block before the cancel flag is re-checked.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// Anything that can go wrong while talking to the model endpoint.
#[derive(Debug)]
pub enum HttpError {
    Stalled,
    Policy(String),
    Io(std::io::Error),
    UnsupportedUrl(String),
    /// The turn was cancelled while the response body was still streaming.
    Cancelled,
    Status { code: u16, body: String },
}

impl HttpError {
    pub fn context_overflow(&self) -> bool {
        let Self::Status { code, body } = self else { return false };
        if matches!(code, 401 | 403 | 429) { return false; }
        let text = body.to_ascii_lowercase().replace(['_', '-'], " ");
        ["context length exceeded", "maximum context length", "context window exceeded",
         "exceeds the available context", "exceeds the context", "context size exceeded",
         "prompt is too long", "prompt too long", "too many input tokens",
         "exceed context size", "exceeds model context", "input length exceeds"]
            .iter().any(|phrase| text.contains(phrase))
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Policy(message) => write!(f, "Action paused: {message}"),
            HttpError::Stalled => write!(f, "Verification repeated without observed progress. Review the failure before resuming."),
            HttpError::Io(err) => write!(f, "network error: {err}"),
            HttpError::UnsupportedUrl(msg) => write!(f, "{msg}"),
            HttpError::Cancelled => write!(f, "turn cancelled"),
            HttpError::Status { code: 401, .. } => write!(f, "Provider authentication failed (401). Check this workspace's selected provider and API key, then retry. No automatic provider switch."),
            HttpError::Status { code, body } => {
                write!(f, "endpoint returned status {code}: {body}")
            }
        }
    }
}

impl std::error::Error for HttpError {}

impl From<ReqwestError> for HttpError {
    fn from(err: ReqwestError) -> Self {
        HttpError::Io(std::io::Error::other(err))
    }
}

/// Parsed `AGENT_BASE_URL`: an `http://` or `https://` base URL with an optional
/// path prefix (e.g. `/v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    base_url: String,
}

impl Endpoint {
    /// Parse an `http://` or `https://` base URL.
    pub fn parse(base_url: &str) -> Result<Self, HttpError> {
        let trimmed = base_url.trim_end_matches('/');
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            return Err(HttpError::UnsupportedUrl(format!(
                "AGENT_BASE_URL must be an http:// or https:// URL, got {base_url:?}"
            )));
        }

        // Reject anything that is not a usable URL here, so a malformed setting
        // reads as a configuration error instead of a network failure.
        reqwest::Url::parse(trimmed).map_err(|err| {
            HttpError::UnsupportedUrl(format!("invalid AGENT_BASE_URL {base_url:?}: {err}"))
        })?;

        Ok(Endpoint { base_url: trimmed.to_string() })
    }

    /// Absolute URL of the resource to post to, relative to the base URL.
    pub fn resource(&self, suffix: &str) -> String {
        format!("{}{}", self.base_url, suffix)
    }
}

/// Response body that hands out lines as they arrive.
pub struct SseStream {
    /// The response body stream, dropped as soon as the turn is cancelled.
    body: Option<BoxStream<'static, Result<Bytes, ReqwestError>>>,
    /// Set by the stdin reader when a turn is cancelled; re-checked between reads.
    cancel: CancelFlag,
    /// Bytes received from the response that have not been handed out yet.
    data: Vec<u8>,
    /// Start of the unconsumed region of `data`.
    data_start: usize,
    finished: bool,
}

/// POST `body` to `endpoint` + `path` and stream the response body back.
///
/// `api_key` is sent as a bearer token when present. Non-2xx responses are
/// drained and reported as [`HttpError::Status`].
///
/// `cancel` is the shared flag set on `Request::Cancel`: when it is set while the
/// body is still streaming, the response is dropped and the read reports
/// [`HttpError::Cancelled`].
pub fn post_stream(
    endpoint: &Endpoint,
    path: &str,
    api_key: Option<&str>,
    cancel: &CancelFlag,
    body: &[u8],
) -> Result<SseStream, HttpError> {
    let mut request = client()
        .post(endpoint.resource(path))
        .header(ACCEPT, "text/event-stream")
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_vec());
    if let Some(api_key) = api_key {
        request = request.bearer_auth(api_key);
    }

    let response = wait_cancellable(request.send(), cancel)??;

    if !response.status().is_success() {
        let code = response.status().as_u16();
        let body = wait_cancellable(response.text(), cancel)??;
        return Err(HttpError::Status { code, body: body.trim().to_string() });
    }

    Ok(SseStream {
        body: Some(response.bytes_stream().boxed()),
        cancel: cancel.clone(),
        data: Vec::new(),
        data_start: 0,
        finished: false,
    })
}

impl SseStream {
    /// Next body line without its newline, or `None` once the body is drained.
    pub fn next_line(&mut self) -> Result<Option<String>, HttpError> {
        loop {
            self.check_cancelled()?;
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
            if !self.fill()? {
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
    }

    /// Pull more body bytes: `Ok(true)` when bytes arrived, `Ok(false)` once the
    /// body is exhausted.
    fn fill(&mut self) -> Result<bool, HttpError> {
        if self.finished {
            return Ok(false);
        }
        loop {
            self.check_cancelled()?;

            // Poll for at most `READ_TIMEOUT`, so a stalled endpoint still notices
            // a cancellation promptly instead of blocking on the response.
            let next = match self.body.as_mut() {
                Some(body) => block_on(async { timeout(READ_TIMEOUT, body.next()).await }),
                // Already cancelled: the response is gone.
                None => return Err(HttpError::Cancelled),
            };

            match next {
                // Nothing arrived in time: loop back around and re-check the flag.
                Err(_elapsed) => continue,
                Ok(None) => {
                    self.finished = true;
                    return Ok(false);
                }
                Ok(Some(chunk)) => {
                    self.data.extend_from_slice(&chunk?);
                    self.compact_data();
                    return Ok(true);
                }
            }
        }
    }

    /// Drop the response once a cancellation was requested.
    fn check_cancelled(&mut self) -> Result<(), HttpError> {
        if self.cancel.load(Ordering::SeqCst) {
            // Dropping the body stream closes the connection with it.
            self.body = None;
            return Err(HttpError::Cancelled);
        }
        Ok(())
    }

    fn compact_data(&mut self) {
        if self.data_start > 4096 {
            self.data.drain(..self.data_start);
            self.data_start = 0;
        }
    }
}

/// The runtime the async transport runs on. The turn loop is driven from one
/// thread, so a single-threaded runtime needs no worker pool.
/// Optional GUI metadata lookup, never on the turn or cancellation path.
pub fn models(endpoint: Endpoint, key: Option<String>) -> Option<serde_json::Value> {
    let mut request = client().get(endpoint.resource("/models")).timeout(Duration::from_secs(15));
    if let Some(key) = key {request = request.bearer_auth(key);}
    block_on(async {
        let response = request.send().await.ok()?.error_for_status().ok()?;
        serde_json::from_slice(&response.bytes().await.ok()?).ok()
    })
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            // Sockets and timers: the transport needs both, and the body reads
            // are polled against a timeout.
            .enable_io()
            .enable_time()
            .build()
            .expect("agent-core: failed to build the HTTP runtime")
    })
}

/// The shared client: rustls for HTTPS, no idle connection pool.
fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            // One request per connection: the agent sends a turn, streams it and
            // drops the response, so pooling would only hold sockets nobody reads.
            .pool_max_idle_per_host(0)
            .build()
            .expect("agent-core: failed to build the HTTP client")
    })
}

/// Keep polling the same pinned transport future, including before headers.
/// Do not impose a request timeout on a slow model or restart its request.
fn wait_cancellable<F: Future>(future: F, cancel: &CancelFlag) -> Result<F::Output, HttpError> {
    block_on(async {
        let mut future = std::pin::pin!(future);
        loop {
            if cancel.load(Ordering::SeqCst) { return Err(HttpError::Cancelled); }
            if let Ok(result) = timeout(READ_TIMEOUT, future.as_mut()).await {
                return if cancel.load(Ordering::SeqCst) { Err(HttpError::Cancelled) } else { Ok(result) };
            }
        }
    })
}

/// Drive one transport future to completion on the shared runtime.
fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().position(|&byte| byte == needle)
}
