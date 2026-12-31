//! Wire protocol shared by the GUI and the local agent process.
//!
//! Messages are newline-delimited JSON (NDJSON): one JSON object per line,
//! tagged with a `"type"` field.

use serde::{Deserialize, Serialize};

pub mod direction;
pub mod desk;
pub mod evidence;
pub mod desk_policy;
pub mod task_scope;
pub mod revision;
pub mod lease;
pub mod action_history;
pub mod planning;
pub mod milestones;
pub mod recovery;

/// A request sent from the GUI to the agent process (one per stdin line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Ask the agent to run one turn against a user prompt.
    StartTurn { prompt: String },
    /// A foreground human Desk message, never a background review.
    StartDeskTurn { prompt: String, invocation_id:String, #[serde(default)] images:Vec<String>, #[serde(default)] active_work:Vec<desk::ActiveWork> },
    RecordDeskReceipt {prompt:String,message:String},
    /// Ask the agent to run one turn with attached image data URLs (e.g. pasted screenshots).
    StartTurnWithImages { prompt: String, images: Vec<String> },
    /// Run a read-only discovery turn (Build/Maintain/Auto/Decision follow-up).
    /// Strips destructive tools (`write`/`edit`/`exec`) at the harness level so discovery
    /// never triggers approval prompts, and optionally runs in a fresh context.
    StartDiscovery {
        prompt: String,
        #[serde(default)]
        fresh_context: bool,
        #[serde(default)] mode:planning::Mode,
    },
    /// Run an operator-approved task in a fresh context with autonomous workspace tool
    /// execution (`write`/`edit`/`exec` run without per-call approval popups) and optional
    /// local auto-commit on completion.
    RunApprovedTask { title: String, description: String },
    RunScopedTask { title: String, description: String, scope: task_scope::Scope },
    StartDeskDiscovery {proposal_id:String,action:desk::DispatchAction,prompt:String,#[serde(default)] mode:planning::Mode},
    RunDeskTask {proposal_id:String,action:desk::DispatchAction,title:String,description:String,authority:desk::TaskAuthority},
    /// Host-owned saved verification, optionally completing the exact accepted milestone.
    RunVerification{proposal_id:String,basis:action_history::DiscoveryBasis,advance_after_pass:bool},
    /// Actual confined one-turn check, no saved permission or edits.
    RunTemporaryVerification{proposal_id:String,basis:action_history::DiscoveryBasis,focus:String,#[serde(default)] original_request:String,#[serde(default)] exact_command:Option<String>},
    /// Reverify and finalize only an exact previously authorized task manifest.
    /// Resume retained foreground ownership under a newly authorized outcome, never a replay.
    ResumeDeskTask{proposal_id:String,pending_session:String,task_id:String,title:String,description:String,guard:desk::DirectTaskGuard},
    ResumeVerifiedTask{proposal_id:String,pending_session:String,task_id:String,basis:action_history::DiscoveryBasis},
    /// Abandon the in-flight turn: the agent stops streaming and reports it as cancelled.
    Cancel { turn_id: u64 },
    /// Answer one pending tool approval. `call_id` names the tool call the agent
    /// asked about and `approved` is the operator's choice: the agent runs the tool
    /// only when it is true, and treats a missing or mismatched answer as a denial.
    ApprovalResponse { call_id: String, approved: bool },
    /// Host effect receipt for the exact foreground action currently awaiting it.
    DeskActionResponse { proposal_id:String, outcome:String },
    /// Accept one task proposal: run `title` + `description` as a turn in a fresh
    /// context, without the session's conversation history.
    AcceptProposal { title: String, description: String },
    /// Close the session this launch is appending to and start a new one: the agent
    /// closes its event log, mints a fresh session directory, drops the conversation
    /// history, and answers with `SessionStarted`.
    NewSession,

    /// Re-open a past session: the agent closes the log it is appending to, re-opens
    /// `.pi/sessions/<session_id>/events.ndjson`, rebuilds its conversation history from the
    /// recorded lines, and answers with `SessionStarted { session_id }` so the window can
    /// repaint that session's transcript instead of the latest one.
    OpenSession { session_id: String },
    /// Persist the workspace direction to `PROJECT_DIRECTION.md` under the workspace
    /// root and answer with `Direction`. The legacy `.pi/direction.md` is read-only.
    SetDirection { text: String },
    /// Persist the workspace provider settings: the agent writes `base_url` and `model`
    /// into `.pi/settings.json` under the workspace root, resolves them again, and answers
    /// with `Config`, so later turns drive the endpoint and model just saved. The API key is
    /// never part of this request and stays exactly as the settings file already carried it.
    SetSettings { base_url: String, model: String },
    /// Save a complete provider selection and optional preferences in one operation.
    ConfigureProvider {
        base_url: String, model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
        #[serde(default)] auto_commit: Option<bool>,
        #[serde(default)] verify_command: Option<String>,
        #[serde(default)] director_preset: Option<String>,
    },
    /// Update optional workspace preferences (API key saved to `.pi/settings.json` when
    /// non-empty, and `auto_commit` toggle). Replies with a live `Preferences` event.
    GetPreferences,
    UpdatePreferences {
        #[serde(default)]
        verify_command: Option<String>,
        #[serde(default)]
        director_preset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_commit: Option<bool>,
    },
    /// Forward one line of typed text to the workspace terminal's shell: the agent writes it
    /// to the shell's stdin over its PTY, and the screen it draws comes back as `TerminalOutput`.
    /// The shell starts on the first line of input, announced by `TerminalStarted`.
    TerminalInput { text: String },
    /// Ask the agent for one live view of the workspace's worktree: the agent answers with
    /// `WorktreeChanges` carrying every path that differs from `HEAD` and its diff, or the
    /// reason git could not answer. No turn id and no API key travels on this request.
    ListChanges,
    /// Coalesced read-only refresh that can run while the model is streaming.
    RefreshChanges,
    /// Stage one workspace-relative path in git and reply with updated `WorktreeChanges`.
    StageFile { path: String },
    /// Unstage one workspace-relative path in git and reply with updated `WorktreeChanges`.
    UnstageFile { path: String },
    /// Stage all current workspace changes and reply with updated `WorktreeChanges`.
    StageAll,
    /// Unstage all currently staged changes and reply with updated `WorktreeChanges`.
    UnstageAll,
    /// Discard unstaged changes to one workspace-relative file and reply with updated `WorktreeChanges`.
    DiscardFile { path: String },
    /// Soft-reset the latest local commit (`git reset --soft HEAD~1`, keeping edits in the working tree).
    UndoLastCommit,
    /// List workspace-relative files for the Files tab (skips `.git`, `target`, `node_modules`).
    ListFiles,
    /// Read one workspace-relative file for the Files viewer.
    ReadFile { path: String },
    /// Commit all current workspace changes locally (never pushes or amends) and reply with `CommitResult`.
    CommitTask { message: String },
    /// Ask the agent process to exit cleanly.
    Shutdown,
}

/// An event emitted by the agent process (one per stdout line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Provider usage for the latest completed turn. `tokens` retains the original
    /// prompt-count field; the optional totals and exact USD string are omitted when
    /// usage or catalog pricing is incomplete.
    ContextUsage {
        tokens: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_tokens: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completion_tokens: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost: Option<String>,
        limit: Option<usize>,
        measured: bool,
        model: String,
    },
    TurnStarted { turn_id: u64, prompt: String },
    /// One streamed slice of assistant text, in the order it arrived.
    AssistantDelta { turn_id: u64, text: String },
    /// One streamed slice of model reasoning/thinking text, in the order it arrived.
    ReasoningDelta { turn_id: u64, text: String },
    /// Live progress heartbeat while the model is streaming a tool call's arguments (e.g. a big `write`).
    ToolStreaming {
        turn_id: u64,
        name: String,
        bytes: usize,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        preview: String,
    },
    /// One tool the model asked for; `call_id` is the provider's tool-call id so a
    /// resumed session can pair the call with its result and rebuild `tool_calls`.
    ToolCall { turn_id: u64, call_id: String, name: String, input: String },
    /// A destructive tool call (`write`, `exec`) waits for the operator's decision
    /// before it runs: `call_id` pairs it with the [`Request::ApprovalResponse`] that
    /// answers it, and `input` carries the arguments the dialog shows.
    ApprovalRequest { turn_id: u64, call_id: String, name: String, input: String },
    /// The model proposed a task to the operator: the GUI asks Accept/Decline, and
    /// [`Request::AcceptProposal`] runs the task in a fresh context.
    Proposal { turn_id: u64, title: String, description: String },
    PlanningResult{turn_id:u64,result:planning::Result},
    /// A typed, no-op Desk proposal. Only an explicit GUI approval can take effect.
    DeskProposal { turn_id: u64, proposal_id: String, proposal: desk::Proposal },
    /// Durable receipt: recorded before effects, and again with the observed outcome.
    DeskDecision { proposal_id: String, outcome: String, #[serde(default,skip_serializing_if="Option::is_none")] admitted_workspace:Option<String> },
    DeskEffectRequested {turn_id:u64,proposal_id:String,invocation_id:String,deadline_ms:u64,effect:desk::ForegroundEffect},
    // Old events remain readable for historical receipts; never executed.
    /// A typed interactive action request; the GUI validates and records its effect.
    DeskActionRequested { turn_id: u64, proposal_id: String, proposal: Box<desk::Proposal>, #[serde(default)] invocation_id:String, deadline_ms:u64 },
    DeskStopRequested {turn_id:u64,proposal_id:String,active_work:desk::ActiveWork,#[serde(default)] invocation_id:String,deadline_ms:u64},
    DeskAnswerRequested {turn_id:u64,proposal_id:String,job_id:String,answers:Vec<desk::ChoiceAnswer>,invocation_id:String,deadline_ms:u64},
    /// Actual human foreground input, distinct from synthetic review prompts.
    DeskForegroundUser {turn_id:u64,prompt:String},
    /// Exact local candidate identity receipt; not conversation/provider replay.
    DeskProjectLookup {turn_id:u64,receipt:desk::ProjectLookupReceipt},
    /// Durable independently inferred conversational restrictions. A lift
    /// applies only to the exact current human turn's workspace(s).
    DeskConversationAssessed {turn_id:u64,assessment:Box<desk::ConversationAssessment>},
    /// Durable background result delivered to the originating Desk conversation.
    DeskJobOutcome { proposal_id: String, message: String, #[serde(default)] model_receipt:String, #[serde(default,skip_serializing_if="Option::is_none")] artifacts:Option<evidence::RecordedArtifacts>, #[serde(default,skip_serializing_if="Option::is_none")] saved_check_error:Option<String> },
    /// Exact same-thread receipt reference. The native transcript resolves
    /// and displays the diagnostic without putting it on the provider wire.
    DeskSavedCheckShown {turn_id:u64,proposal_id:String},
    /// Actual native user decision, never a model tool or synthetic user text.
    DeskTrustedCheckDecision { job_id:String, approved:bool, outcome:String },
    /// One non-authorizing acknowledgement attached to this exact user turn.
    DeskReaction { turn_id: u64, emoji: String },
    DeskDispatchLinked { proposal_id: String, action: desk::DispatchAction, turn_id: u64, session_id: String, #[serde(default)] mode:Option<planning::Mode> },
    /// Files one turn changed in the workspace (successful `write` calls), so the
    /// GUI can report them once the turn is over.
    FilesChanged { turn_id: u64, files: Vec<String> },
    /// The old-vs-new change one successful `write` made over a file that already
    /// existed, as a unified diff. The GUI's diff-review pane renders it in the turn it
    /// belongs to, and `path` is the workspace-relative file it describes. A write that
    /// created a new file, or one that changed nothing, emits no diff — only `FilesChanged`.
    FileDiff { turn_id: u64, path: String, diff: String },
    /// The output of one tool call, tagged with the `call_id` it answers.
    ToolResult { turn_id: u64, call_id: String, name: String, output: String },
    /// Actual exit status of the harness-owned verification command.
    VerificationObserved { turn_id: u64, command: String, passed: bool,
        #[serde(default)] revision: Option<revision::Revision>,
        #[serde(default)] observed_at: Option<u64>,
        #[serde(default)] temporary: bool,
    },
    VerificationSkipped { turn_id: u64, reason: String, #[serde(default)] observed_at: Option<u64>, #[serde(default)] temporary: bool },
    /// Local-only diagnosis linking a failed model-chosen temporary attempt
    /// to a separate corrected proposal. It is not itself a check result.
    TemporaryCheckDiagnosis { turn_id:u64, first_command:String, reason:String, followup_command:Option<String> },
    VerificationCommitted {turn_id:u64, tested:revision::Revision, committed:revision::Revision},
    MilestoneAdvanced{turn_id:u64},
    TurnCompleted { turn_id: u64 },
    /// A turn could not finish: carries the failure reason the agent reported.
    TurnFailed { turn_id: u64, error: String },
    /// The turn was abandoned on request (`Request::Cancel`) instead of failing.
    TurnCancelled { turn_id: u64 },
    /// The workspace's saved direction from `PROJECT_DIRECTION.md` (or the read-only
    /// legacy fallback): reported at launch and after `Request::SetDirection` persists
    /// a new authoritative document, so the window shows the direction every turn uses.
    Direction { text: String },
    /// A new session directory is being appended to, in answer to `Request::NewSession`:
    /// the window drops what it was showing and `session_id` names the fresh log.
    SessionStarted { session_id: String },
    SessionOpenFailed { session_id: String, error: String },
    /// The provider settings one launch resolved at startup, before any turn: `base_url`
    /// and `model` name the endpoint and model the turns drive, so the window can show which
    /// provider it is talking to. The API key never travels on the wire, and an empty field
    /// means that value could not be resolved from `.pi/settings.json` or the environment.
    Config { base_url: String, model: String },
    /// Live workspace preferences (never carries a raw API key).
    Preferences { has_api_key: bool, auto_commit: bool, #[serde(default)] verify_command: String, #[serde(default)] director_preset: String },
    /// The workspace terminal's shell is running: reported once when the shell spawns
    /// (on the first `TerminalInput`), so the window knows the terminal is live.
    TerminalStarted,
    /// The terminal screen after one batch of PTY output: `text` carries the rendered rows,
    /// oldest first, with trailing blank rows trimmed.
    TerminalOutput { text: String },
    /// The terminal's shell exited, carrying its exit code.
    TerminalExited { code: i32 },
    /// One live view of the workspace's worktree, in answer to `Request::ListChanges`:
    /// every path that differs from `HEAD` with its unified diff, workspace-relative and in
    /// the order git reported them. When git is missing, fails, or overruns its deadline the
    /// reason arrives as `error` on this same event with `changes` empty, so a failure is a
    /// status the window can show rather than a panic or a hang. The line is a live view of
    /// the workspace, never a turn's record, so it stays out of the session log — and no API
    /// key ever travels on it.
    WorktreeChanges {
        changes: Vec<WorktreeChange>,
        /// Why the worktree could not be read; absent when the changes were reported.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Result of an automatic or explicit local git commit (never pushed).
    CommitResult {
        #[serde(skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Live workspace file list in answer to `Request::ListFiles`.
    FileTree { files: Vec<String> },
    /// Live file contents in answer to `Request::ReadFile`.
    FileContent {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Live plain-English task checklist emitted by the `update_plan` tool.
    PlanUpdated {
        turn_id: u64,
        steps: Vec<PlanStep>,
    },
}

/// One step in the live task checklist shown above the composer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub title: String,
    /// `"pending"`, `"in_progress"`, or `"done"`.
    pub status: String,
}

/// One worktree-vs-`HEAD` change on the wire: a workspace-relative path and the unified
/// diff describing it. A tracked modification carries its hunks; an untracked file carries a
/// whole-file addition in the same shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeChange {
    /// The path relative to the workspace root.
    pub path: String,
    /// The unified diff for that path.
    pub diff: String,
    /// Short git status badge: `"M"`, `"A"`, `"D"`, `"R"`, `"?"`.
    #[serde(default)]
    pub status: String,
    /// Whether this path currently has staged changes in the index.
    #[serde(default)]
    pub staged: bool,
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
    fn context_usage_round_trips_counts_and_exact_cost() {
        let event = Event::ContextUsage {
            tokens: 321,
            prompt_tokens: Some(500),
            completion_tokens: Some(75),
            cost: Some("$0.000675".into()),
            limit: Some(65_536),
            measured: true,
            model: "smoke-builder".into(),
        };
        let line = event.to_line().unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["prompt_tokens"], 500);
        assert_eq!(value["completion_tokens"], 75);
        assert_eq!(value["cost"], "$0.000675");
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }

    #[test]
    fn context_usage_is_backward_compatible_and_quiet_without_a_price() {
        let event = Event::ContextUsage {
            tokens: 321,
            prompt_tokens: Some(321),
            completion_tokens: None,
            cost: None,
            limit: None,
            measured: true,
            model: "unpriced-model".into(),
        };
        let line = event.to_line().unwrap();
        assert!(!line.contains("cost"));
        assert!(!line.contains("completion_tokens"));
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);

        let old = r#"{"type":"context_usage","tokens":12,"limit":null,"measured":false,"model":"local"}"#;
        assert_eq!(serde_json::from_str::<Event>(old).unwrap(), Event::ContextUsage {
            tokens: 12,
            prompt_tokens: None,
            completion_tokens: None,
            cost: None,
            limit: None,
            measured: false,
            model: "local".into(),
        });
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

    #[test]
    fn tool_events_round_trip_with_their_call_id() {
        let call = Event::ToolCall { turn_id: 3, call_id: "call_write_1".into(), name: "write".into(), input: "{}".into() };
        let line = call.to_line().unwrap();
        assert_eq!(line, r#"{"type":"tool_call","turn_id":3,"call_id":"call_write_1","name":"write","input":"{}"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), call);

        let result = Event::ToolResult { turn_id: 3, call_id: "call_write_1".into(), name: "write".into(), output: "wrote 2 bytes".into() };
        let line = result.to_line().unwrap();
        assert_eq!(line, r#"{"type":"tool_result","turn_id":3,"call_id":"call_write_1","name":"write","output":"wrote 2 bytes"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), result);
    }

    #[test]
    fn file_diff_round_trips_on_the_path_and_diff_it_describes() {
        let event = Event::FileDiff {
            turn_id: 2,
            path: "notes.txt".to_string(),
            diff: "--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-old\n+new\n".to_string(),
        };

        let line = event.to_line().unwrap();
        assert!(line.starts_with(r#"{"type":"file_diff","turn_id":2"#), "unexpected wire shape: {line}");
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }

    #[test]
    fn approval_events_round_trip_on_their_call_id() {
        let request = Event::ApprovalRequest { turn_id: 3, call_id: "call_write_1".into(), name: "write".into(), input: "{}".into() };
        let line = request.to_line().unwrap();
        assert_eq!(line, r#"{"type":"approval_request","turn_id":3,"call_id":"call_write_1","name":"write","input":"{}"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), request);

        let answer = Request::ApprovalResponse { call_id: "call_write_1".into(), approved: true };
        let line = serde_json::to_string(&answer).unwrap();
        assert_eq!(line, r#"{"type":"approval_response","call_id":"call_write_1","approved":true}"#);
        assert_eq!(Request::from_line(&line).unwrap(), answer);
    }

    #[test]
    fn proposal_and_files_changed_round_trip_on_their_turn() {
        let proposal = Event::Proposal { turn_id: 2, title: "Add changelog".into(), description: "Write a CHANGELOG entry".into() };
        let line = proposal.to_line().unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), proposal);

        let changed = Event::FilesChanged { turn_id: 2, files: vec!["notes.txt".to_string()] };
        let line = changed.to_line().unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), changed);

        let accept = Request::AcceptProposal { title: "Add changelog".into(), description: "Write a CHANGELOG entry".into() };
        let line = serde_json::to_string(&accept).unwrap();
        assert_eq!(Request::from_line(&line).unwrap(), accept);
}

    #[test]
    fn new_session_request_round_trips() {
        let line = serde_json::to_string(&Request::NewSession).unwrap();
        assert_eq!(line, r#"{"type":"new_session"}"#);
        assert_eq!(Request::from_line(&line).unwrap(), Request::NewSession);
    }

    #[test]
    fn open_session_request_round_trips() {
        let req = Request::OpenSession { session_id: "20260101-120000-001-4242".into() };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"type":"open_session","session_id":"20260101-120000-001-4242"}"#);
        assert_eq!(Request::from_line(&line).unwrap(), req);
    }

    #[test]
    fn session_started_round_trips_as_one_line() {
        let event = Event::SessionStarted { session_id: "20260101-120000-001-4242".into() };
        let line = event.to_line().unwrap();
        assert_eq!(line, r#"{"type":"session_started","session_id":"20260101-120000-001-4242"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }

    #[test]
    fn direction_request_and_event_round_trip() {
        let req = Request::SetDirection { text: "keep the rewrite minimal".into() };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(Request::from_line(&line).unwrap(), req);

        let event = Event::Direction { text: "keep the rewrite minimal".into() };
        let line = event.to_line().unwrap();
        assert_eq!(line, r#"{"type":"direction","text":"keep the rewrite minimal"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }

    #[test]
    fn settings_request_round_trips_without_an_api_key() {
        let req = Request::SetSettings {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "strata-local".into(),
        };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"type":"set_settings","base_url":"http://127.0.0.1:8080/v1","model":"strata-local"}"#);
        assert!(!line.contains("api_key"), "the wire must never carry an API key, got {line:?}");
        assert_eq!(Request::from_line(&line).unwrap(), req);
    }

    #[test]
    fn config_event_round_trips_without_an_api_key() {
        let event = Event::Config {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "strata-local".into(),
        };
        let line = event.to_line().unwrap();
        assert_eq!(line, r#"{"type":"config","base_url":"http://127.0.0.1:8080/v1","model":"strata-local"}"#);
        assert!(!line.contains("api_key"), "the wire must never carry an API key, got {line:?}");
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
    }
    #[test]
    fn terminal_input_request_round_trips_as_one_line() {
        let req = Request::TerminalInput { text: "printf hi\n".into() };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"type":"terminal_input","text":"printf hi\n"}"#);
        assert_eq!(Request::from_line(&line).unwrap(), req);
    }

    #[test]
    fn terminal_events_round_trip_as_one_line_each() {
        let started = Event::TerminalStarted;
        let line = started.to_line().unwrap();
        assert_eq!(line, r#"{"type":"terminal_started"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), started);

        let output = Event::TerminalOutput { text: "hi".into() };
        let line = output.to_line().unwrap();
        assert_eq!(line, r#"{"type":"terminal_output","text":"hi"}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), output);

        let exited = Event::TerminalExited { code: 0 };
        let line = exited.to_line().unwrap();
        assert_eq!(line, r#"{"type":"terminal_exited","code":0}"#);
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), exited);
    }

    #[test]
    fn list_changes_request_and_worktree_changes_event_round_trip_without_an_api_key() {
        let req = Request::ListChanges;
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"type":"list_changes"}"#);
        assert!(!line.contains("api_key"), "the wire must never carry an API key, got {line:?}");
        assert_eq!(Request::from_line(&line).unwrap(), req);

        // A workspace-relative modification and a new file, each with its diff.
        let event = Event::WorktreeChanges {
            changes: vec![
                WorktreeChange {
                    path: "notes.txt".to_string(),
                    diff: "diff --git a/notes.txt b/notes.txt\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n".to_string(),
                    status: "M".to_string(),
                    staged: false,
                },
                WorktreeChange {
                    path: "docs/added.md".to_string(),
                    diff: "diff --git a/docs/added.md b/docs/added.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/added.md\n@@ -0,0 +1,1 @@\n+fresh\n".to_string(),
                    status: "A".to_string(),
                    staged: false,
                },
            ],
            error: None,
        };

        let line = event.to_line().unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
        assert!(line.starts_with(r#"{"type":"worktree_changes","changes":["#), "unexpected wire shape: {line}");
        assert!(!line.contains("error"), "a reported success carries no error field, got {line:?}");

        // Every path stays inside the workspace, and every diff travels with its path.
        let Event::WorktreeChanges { ref changes, .. } = event else { unreachable!() };
        for change in changes {
            assert!(!change.path.starts_with('/'), "path must be workspace-relative: {}", change.path);
            assert!(!change.path.contains(".."), "path must not escape the workspace: {}", change.path);
            assert!(!change.diff.is_empty(), "{} should carry its diff", change.path);
        }
        assert!(line.contains("notes.txt") && line.contains("docs/added.md"), "both paths on the wire: {line}");
        assert!(!line.contains("api_key"), "the wire must never carry an API key, got {line:?}");
    }

    #[test]
    fn a_worktree_failure_round_trips_as_a_status_on_the_same_event() {
        let event = Event::WorktreeChanges {
            changes: Vec::new(),
            error: Some("`git diff HEAD --name-only` failed: not a git repository".to_string()),
        };

        let line = event.to_line().unwrap();
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
        assert!(line.contains(r#""error":"#) || line.contains(r#""error": "#), "the reason should be on the line: {line}");
        assert!(!line.contains("api_key"), "the wire must never carry an API key, got {line:?}");
    }
}
