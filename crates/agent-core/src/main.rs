//! Agent process: reads NDJSON requests from a stdin reader thread, runs the native
//! turn loop against an OpenAI-compatible endpoint, emits NDJSON events on stdout,
//! and exits cleanly on `Shutdown`. `Cancel` does not travel through the request
//! channel: it raises a shared flag the streaming reader re-checks between socket
//! reads, so a stalled turn can be abandoned while stdin keeps being served.
//!
//! Every emitted event is also mirrored, in the same order, as one NDJSON line per
//! line to `.pi/sessions/<session-id>/events.ndjson` under the workspace root.
//!
//! Destructive tools (`write`, `exec`) are gated per call: the turn emits an
//! `ApprovalRequest` and blocks until a matching `ApprovalResponse` arrives on the
//! approval channel, so a call runs only when the GUI answers that it is allowed.
//! A missing or mismatched answer denies it and the model is told "denied by user".
//!
//! A launch resumes the most recent session directory instead of minting a new one:
//! its recorded lines are replayed back into the conversation history before the
//! first turn, so relaunching in the same workspace continues the prior chat.
//! `NewSession` switches sessions inside one launch: the current log is closed, a
//! fresh `.pi/sessions/<id>` directory is minted and appended to, the conversation
//! history is dropped so the next turn re-seeds the system prompt, and the launch
//! answers with `SessionStarted`.
//! `OpenSession` switches back to a recorded session instead: the launch closes the log it
//! was appending to, re-opens `.pi/sessions/<session-id>/events.ndjson`, replays its lines
//! into the conversation history, and answers with `SessionStarted` again.
//!
//! A launch resolves its provider settings once, from `.pi/settings.json` under the
//! workspace root with `AGENT_BASE_URL`/`AGENT_MODEL`/`AGENT_API_KEY` behind every field,
//! drives every turn with them, and reports the endpoint and model it settled on as one
//! `Config` event before the first turn. The API key stays off the wire. `SetSettings` saves a
//! new endpoint and model into that settings file, resolves again, and echoes the same `Config`
//! event, so the turns after it drive the provider just saved.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

mod context;
mod direction;
mod desk_intent;

mod http;
mod limits;
mod llm;
mod pricing;
mod tools;
mod research;
mod settings;

mod turn;
mod terminal;
mod git;

use crate::http::HttpError;
use llm::{ChatClient, ToolCall};
use tools::ToolRegistry;
use protocol::{Event, Request, WorktreeChange};
use serde_json::{json, Value};
fn main() {
    let root=std::env::current_dir().ok().and_then(|path|protocol::desk::workspace_identity(&path).ok());
    let _lease=match root.as_deref().map(protocol::lease::acquire).transpose(){
        Ok(lease)=>lease,Err(e)=>{eprintln!("{e}");std::process::exit(1);}
    };
    if let (Some(target),Some(desk))=(root.as_deref(),protocol::desk::root()){
        if !protocol::desk::is_desk(target){
            if let Err(error)=protocol::recovery::reconcile_dead_pending_run(&desk,target){eprintln!("Interrupted task journal not reconciled: {error}");}
        }
    }
    let mut stdout = io::stdout();

    // Accumulated conversation history for the whole session: every turn's
    // user prompts, assistant replies, tool calls, and tool results stay in it
    // so later chat-completions requests carry the full context. A resumed
    // session starts from the history its recorded events rebuild.
    let mut event_log = SessionLog::open();
    let mut next_turn_id=event_log.next_turn_id();
    let mut history = rebuild_history(event_log.replayed());
    if event_log.resumed {
        seed_system_prompt(&mut history);
    }

    // How many serialized bytes one outgoing request's messages may carry: the window the
    // provider reads, resolved once for the launch. The conversation history and the session
    // log stay whole whatever it is.
    let byte_budget = context::byte_budget();
    let mut limits=limits::Limits::default();
    let mut director_limits: Option<(settings::Settings, limits::Limits)> = None;

    // Resolve this workspace's provider settings and report what they settled on before
    // any turn, so the window shows the endpoint and model the turns will use. The API key
    // resolves here too and is never written to stdout or the session log.
    let mut settings = settings::Settings::load();
    if !write_event(
        &mut stdout,
        &mut event_log,
        &Event::Config {
            base_url: settings.base_url().unwrap_or_default().to_string(),
            model: settings.model().unwrap_or_default().to_string(),
        },
    ) {
        std::process::exit(1);
    }

    // Report the workspace's saved direction, if any, so the GUI can show the
    // direction this launch's turns work under — fresh and resumed alike.
    if let Some(direction_text) = direction::read() {
        if !write_event(&mut stdout, &mut event_log, &Event::Direction { text: direction_text }) {
            std::process::exit(1);
        }
    }

    // Cancellation never queues behind a running turn: the stdin reader raises
    // this flag and the streaming reader re-checks it between socket reads.
    let cancellation = Arc::new(TurnCancellation::default());
    let cancel = Arc::clone(&cancellation.flag);
    let (requests, received) = mpsc::channel::<Request>();
    let (approvals, answers) = mpsc::channel::<Request>();
    let (tty, terminal_worker) = terminal::worker();
    spawn_request_reader(requests, tty, approvals, Arc::clone(&cancellation));

    while let Ok(request) = received.recv() {
        let latest = settings::Settings::load();
        if latest != settings {
            settings = latest;
            if limits.enabled { limits.discover(&settings); }
            if !write_event(&mut stdout,&mut event_log,&Event::Config {
                base_url: settings.base_url().unwrap_or_default().to_owned(),
                model: settings.model().unwrap_or_default().to_owned(),
            }) { std::process::exit(1); }
        }
        let task_authority=match &request{
            Request::RunDeskTask{proposal_id,authority,..}=>Some((proposal_id.clone(),authority.clone())),
            Request::ResumeDeskTask{proposal_id,guard,..}=>Some((proposal_id.clone(),protocol::desk::TaskAuthority::Foreground{guard:guard.clone()})),
            Request::RunScopedTask{scope,..}=>Some((format!("local-{}-{}",event_log.session_id,next_turn_id),protocol::desk::TaskAuthority::Standing{scope:scope.clone()})),
            Request::RunApprovedTask{..}|Request::AcceptProposal{..}=>Some((format!("local-{}-{}",event_log.session_id,next_turn_id),protocol::desk::TaskAuthority::Reviewed)),_=>None};
        let direct_guard=match &request{Request::RunDeskTask{authority:protocol::desk::TaskAuthority::Foreground{guard},..}=>Some(guard.clone()),Request::ResumeDeskTask{guard,..}=>Some(guard.clone()),_=>None};
        let continuation=match &request{Request::ResumeDeskTask{pending_session,task_id,..}=>Some((pending_session.clone(),task_id.clone())),_=>None};
        let direct_task=matches!(&request,Request::RunDeskTask{authority:protocol::desk::TaskAuthority::Foreground{..},..}|Request::ResumeDeskTask{..});
        let invocation_id=match &request { Request::StartDeskTurn{invocation_id,..}=>Some(invocation_id.clone()),_=>None };
        let interactive_desk=invocation_id.is_some();
        let desk_active_work=match &request{Request::StartDeskTurn{active_work,..}=>active_work.clone(),_=>vec![]};
        let discovery_mode=match &request{Request::StartDiscovery{mode,..}|Request::StartDeskDiscovery{mode,..}=>Some(*mode),Request::RunTemporaryVerification{..}=>Some(protocol::planning::Mode::Verification),_=>None};
        let (request,link)=match request{
            Request::StartDeskTurn { prompt,images,.. } => (Request::StartTurnWithImages { prompt,images },None),
            Request::StartTurn { prompt } => (Request::StartTurnWithImages { prompt,images:vec![] },None),
            Request::StartDeskDiscovery{proposal_id,action,prompt,mode}=>(Request::StartDiscovery{prompt,fresh_context:true,mode},Some((proposal_id,action))),
            Request::RunDeskTask{proposal_id,action,title,description,authority}=>(if let protocol::desk::TaskAuthority::Standing{scope}=authority{Request::RunScopedTask{title,description,scope}}else{Request::RunApprovedTask{title,description}},Some((proposal_id,action))),
            Request::ResumeDeskTask{proposal_id,title,description,..}=>(Request::RunApprovedTask{title,description},Some((proposal_id,protocol::desk::DispatchAction::Task))),
            Request::ResumeVerifiedTask{ref proposal_id,..}=>{let id=proposal_id.clone();(request,Some((id,protocol::desk::DispatchAction::Task)))},
            Request::RunTemporaryVerification{ref proposal_id,..}=>{let id=proposal_id.clone();(request,Some((id,protocol::desk::DispatchAction::Verify)))},
            Request::RunVerification{ref proposal_id,..}=>{let id=proposal_id.clone();(request,Some((id,protocol::desk::DispatchAction::Verify)))},
            other=>(other,None),
        };
        if let Some((proposal_id,action))=link{
            let session_id=event_log.session_id.clone();
            if !write_event(&mut stdout,&mut event_log,&Event::DeskDispatchLinked{proposal_id,action,turn_id:next_turn_id,session_id,mode:discovery_mode}){std::process::exit(1);}
        }
        let scope=match &request {Request::RunScopedTask{scope,..}=>Some(scope.clone()),_=>None};
        let autonomous = matches!(request, Request::RunApprovedTask { .. } | Request::RunScopedTask { .. });
        match request {
            Request::RecordDeskReceipt{prompt,message}=>{
                if !std::env::current_dir().ok().is_some_and(|p|protocol::desk::is_desk(&p)){continue;}
                let turn_id=next_turn_id;next_turn_id+=1;
                for event in [Event::TurnStarted{turn_id,prompt:prompt.clone()},Event::AssistantDelta{turn_id,text:message.clone()},Event::TurnCompleted{turn_id}]{
                    if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}
                }
                history.push(json!({"role":"user","content":prompt}));history.push(json!({"role":"assistant","content":message}));
            }
            Request::StartDeskDiscovery{..}|Request::RunDeskTask{..}|Request::ResumeDeskTask{..}=>unreachable!("Desk requests are normalized above"),
            Request::Shutdown => {
                let _ = stdout.flush();
                return;
            }
            Request::Cancel { turn_id } => {
                // The reader thread raises the flag itself and never forwards a
                // `Cancel`, so this arm only keeps the match exhaustive.
                eprintln!("agent-core: turn {turn_id} already marked cancelled");
            }

            Request::DeskActionResponse{..}=>{},
            Request::ApprovalResponse { call_id, .. } => {
                // The reader thread answers approvals on their own channel and never
                // forwards one here, so this arm only keeps the match exhaustive.
                eprintln!("agent-core: approval for {call_id} arrived with nothing waiting");
            }

            Request::AcceptProposal { title, description } | Request::RunApprovedTask { title, description } | Request::RunScopedTask {title,description,..} => {
                // The accepted task runs in a fresh context: an empty message
                // vector, so the turn sees only the system prompt and the task
                // itself — never the session's conversation history. Its events
                // still go to the GUI and the session log like any other turn.
                let turn_id = next_turn_id;
                next_turn_id += 1;

                // The launch's resolved settings drive the accepted task's turn.
                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();

                // A stale cancellation must not abort the accepted turn.
                let _active_turn = cancellation.start(turn_id);

                let mut prompt = format!("{title}: {description}");
                let mut fresh_context: Vec<Value> = Vec::new();
                if let Some(scope)=&scope {
                    if protocol::recovery::has_unresolved(tools.root()){
                        if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error:"Workspace needs interrupted-task recovery review.".into()}){std::process::exit(1);}
                        continue;
                    }
                    if let Err(error)=scope.validate_initial(tools.root(),&description) {
                        if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error}) {std::process::exit(1);}
                        continue;
                    }
                }
                if direct_task && direct_guard.is_none(){
                    if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error:"Direct task authority missing; no edit started.".into()}){std::process::exit(1);}
                    continue;
                }
                if let Some(guard)=&direct_guard{
                    if continuation.is_none() && protocol::recovery::has_unresolved(tools.root()) || guard.validate(tools.root()).is_err()||guard.validate_authority(tools.root()).is_err(){
                        if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error:"Direct task state changed or needs recovery; no edit started.".into()}){std::process::exit(1);}
                        continue;
                    }
                }
                if continuation.is_none() && protocol::recovery::has_unresolved(tools.root()){
                    if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error:"Workspace has a preserved prior task; inspect or resume exact ownership before new edits.".into()}){std::process::exit(1);}
                    continue;
                }
                let mut verified_revision=None;
                let thread=event_log.session_id.clone();
                let (task_id,authority)=task_authority.map_or((None,None),|(id,a)|(Some(id),Some(a)));
                let mut pending=protocol::recovery::Pending{title:title.clone(),description,stage:"Starting task".into(),ownership:None,task_id,authority,direction:protocol::direction::snapshot(tools.root()).ok(),check_history_complete:true,local_check:None,continuation_of:None,verified_uncommitted:None};
                let prepared=(||->Result<git::task::Task,String>{
                    if let Some((session,prior_id))=&continuation{
                        let guard=direct_guard.as_ref().ok_or("Missing direct continuation authority")?;
                        let (actual_session,prior)=protocol::recovery::sole_pending(tools.root()).map_err(|e|e.to_string())?.ok_or("No exact interrupted task remains")?;
                        if actual_session!=*session||prior.task_id.as_ref()!=Some(prior_id)||pending.task_id.as_ref()==Some(prior_id)||!prior.check_history_complete{
                            return Err("Interrupted task identity or verification history is unavailable; no edits started".into());
                        }
                        if prior.direction!=pending.direction||prior.direction.is_none(){return Err("Direction changed since interrupted task".into());}
                        let Some(protocol::desk::TaskAuthority::Foreground{guard:old})=prior.authority.as_ref() else{return Err("Prior task did not have direct foreground authority".into());};
                        old.validate_authority(tools.root())?;
                        let manifest=prior.ownership.as_ref().ok_or("No recorded task ownership")?;
                        if !manifest.owned.keys().all(|path|old.allows_path(path)&&guard.allows_path(path)){
                            return Err("Retained edits fall outside the newly authorized scope; review required before continuation".into());
                        }
                        if prior.local_check.as_ref().is_some_and(|check|!check.valid()){
                            return Err("Retained local verification is malformed".into());
                        }
                        let mut task=git::task::Task::resume(tools.root(),&prior)?;
                        pending.local_check=prior.local_check.clone();
                        pending.continuation_of=Some(prior_id.clone());
                        pending.stage="Continuing exact retained ownership".into();
                        guard.validate(tools.root())?;
                        guard.validate_authority(tools.root())?;
                        prompt=format!("Previous interrupted task (context only, superseded by the current instruction): {}: {}\nCurrent authorized outcome: {prompt}\nInspect the retained edits before proceeding. Complete the current outcome, including any required correction of prior work, not the old request. Existing verification authority remains unchanged.",prior.title,prior.description);
                        task.adopt_checkpoint(session.clone(),&prior,pending)?;
                        Ok(task)
                    }else{
                        let mut task=git::task::Task::begin(tools.root());
                        task.attach_checkpoint(thread,pending)?;
                        Ok(task)
                    }
                })();
                let mut task=match prepared{
                    Ok(task)=>task,
                    Err(error)=>{
                        if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error}){std::process::exit(1);}
                        continue;
                    }
                };
                let mut tool_started = false;
                let outcome = turn::run_turn(
                    turn::Turn {
                        turn_id, prompt: &prompt, images: &[], messages: &mut fresh_context,
                        byte_budget, limits:&mut limits, client: &client, tools: &tools, cancel: &cancel,
                        read_only: false, planning_mode:None, task: Some(&mut task), scope: scope.as_ref(), direct_guard:direct_guard.as_ref(), caller_settings:Some(&settings), interactive_desk,invocation_id:invocation_id.as_deref(),desk_active_work:&desk_active_work,desk_dialogue:&desk_intent::Dialogue::default(),desk_session_id:None,temporary_verify:None,
                    },
                    &mut |event| {
                        if matches!(event, Event::ToolCall{..}) { tool_started = true; }
                        if let Event::VerificationObserved{passed,revision,..}=&event {verified_revision=if *passed{revision.clone()}else{None};}
                        if autonomous && matches!(event, Event::ApprovalRequest { .. }) { return; }
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    &mut |call_id| autonomous || await_approval(&answers, call_id),
                    &mut |id,deadline|await_desk_action(&answers,id,deadline,&cancel)
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        eprintln!("agent-core: turn {turn_id} cancelled");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        if continuation.is_none() && !tool_started && matches!(&err, HttpError::Io(_) | HttpError::Status{..}) {
                            if let Err(e) = task.clear_checkpoint() { eprintln!("Checkpoint cleanup: {e}"); }
                        }
                        eprintln!("agent-core: turn {turn_id} failed: {err}");
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {
                        // Linearize Stop against the commit/close-out boundary. A Stop
                        // accepted before this point preserves the recovery checkpoint;
                        // one arriving once close-out started cannot cancel a later turn
                        // or pretend a completed commit was undone.
                        if !cancellation.begin_finalize(turn_id) {
                            let _=task.checkpoint_stage("Stopped before task close-out. Review current edits and verification before resuming.");
                            if !write_event(&mut stdout,&mut event_log,&Event::TurnCancelled{turn_id}) {std::process::exit(1);}
                            continue;
                        }
                        let _=task.checkpoint_stage("Task returned. Check Review and Git history before continuing.");
                        let mut commit_blocked=false;
                        if settings.auto_commit() && verified_revision.is_some() && verified_revision==protocol::revision::capture(tools.root()) && !cancel.load(Ordering::SeqCst) && scope.as_ref().is_none_or(|s|s.validate_authorization(tools.root()).is_ok()) && direct_guard.as_ref().is_none_or(|g|g.validate_authority(tools.root()).is_ok()) {
                            let result = match task.commit(&title) {
                                Ok(Some((hash, subject))) => Some(Event::CommitResult {
                                    hash: Some(hash), subject: Some(subject), error: None,
                                }),
                                Ok(None) => None,
                                Err(error) => {commit_blocked=true;Some(Event::CommitResult { hash: None, subject: None, error: Some(error) })},
                            };
                            if let Some(event)=result{
                                let committed_hash=match &event{Event::CommitResult{hash,..}=>hash.as_deref(),_=>None};
                                if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}
                                if let (Some(hash),Some(tested),Some(committed))=(committed_hash,verified_revision.clone(),protocol::revision::capture(tools.root())){
                                    if committed.head.starts_with(hash)&&tested.content_fingerprint.is_some()&&tested.content_fingerprint==committed.content_fingerprint
                                        &&!write_event(&mut stdout,&mut event_log,&Event::VerificationCommitted{turn_id,tested,committed}){std::process::exit(1);}
                                }
                            }
                        }
                        if task.has_changes(){
                            // Disabling auto-commit changes delivery, not ownership.
                            // Never turn verified retained edits into unattributed dirt.
                            let retained=if !settings.auto_commit(){
                                verified_revision.clone().filter(|revision|protocol::revision::capture(tools.root()).as_ref()==Some(revision)
                                    &&scope.as_ref().is_none_or(|s|s.validate_authorization(tools.root()).is_ok())
                                    &&direct_guard.as_ref().is_none_or(|g|g.validate_authority(tools.root()).is_ok()))
                                    .is_some_and(|revision|task.mark_verified_uncommitted(revision).is_ok())
                            }else{false};
                            if !retained{let _=task.checkpoint_stage("Commit or verification unresolved. Exact ownership retained for recovery review.");}
                        }else if commit_blocked{
                            let _=task.checkpoint_stage("Commit unresolved. Exact ownership retained for recovery review.");
                        }else if let Err(e)=task.clear_checkpoint(){eprintln!("Checkpoint cleanup: {e}");}
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCompleted { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                }
            }

            Request::RunTemporaryVerification{basis,focus,original_request,exact_command,..}=>{
                let turn_id=next_turn_id;next_turn_id+=1;
                let _active=cancellation.start(turn_id);let tools=ToolRegistry::new();
                if tools.is_desk()||!protocol::desk::registered_workspace(tools.root())||!basis.current(tools.root())||focus.trim().is_empty()||exact_command.as_ref().is_some_and(|command|command.trim().is_empty()||!original_request.contains(command)){
                    for event in [Event::TurnStarted{turn_id,prompt:"Temporary confined verification".into()},Event::TurnFailed{turn_id,error:"Verification basis, registration or focus changed; no check executed.".into()}]{
                        if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}
                    }
                    continue;
                }
                let client=match ChatClient::from_settings(&settings){Ok(client)=>client,Err(error)=>{
                    if !write_event(&mut stdout,&mut event_log,&Event::TurnFailed{turn_id,error:error.to_string()}){std::process::exit(1);}continue;
                }};
                let prompt=format!("Human-requested temporary verification (not implementation): {focus}\nOriginal native human request: {original_request}\nPinned literal human command (if any): {}\nInspect actual project inputs read-only. Choose one meaningful actual confined check of the requested behavior. If a literal human command is pinned, use propose_verification with that exact command unchanged in the copied source. Otherwise use propose_temporary_check: the host creates test files in private writable scratch, runs exact executable argv steps from scratch, and exposes the immutable copied source as AGENT_MAX_SOURCE_ROOT. Generated outputs default scratch; no project-relative output declarations or shell quoting are needed. Do not edit any files, save or change the project's Verify Command, commit, request broader permissions, or advance a milestone. If the check truly cannot run confined, report that no check ran; nothing broader will execute. Never claim a result before the harness runs it. If a literal human command is pinned, propose that exact command unchanged.",exact_command.as_deref().unwrap_or("none"));
                let context=turn::TemporaryVerificationContext{basis:&basis,original_request:&original_request,focus:&focus,exact_command:exact_command.as_deref()};
                let mut fresh_context=vec![];
                let outcome=turn::run_turn(turn::Turn{turn_id,prompt:&prompt,images:&[],messages:&mut fresh_context,byte_budget,limits:&mut limits,client:&client,tools:&tools,cancel:&cancel,read_only:true,planning_mode:Some(protocol::planning::Mode::Verification),task:None,scope:None,direct_guard:None,caller_settings:Some(&settings),interactive_desk:false,invocation_id:None,desk_active_work:&[],desk_dialogue:&desk_intent::Dialogue::default(),desk_session_id:None,temporary_verify:Some(&context)},
                    &mut |event|{if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}},
                    &mut |_|false,&mut |_,_|Err(HttpError::Policy("No foreground mutation in temporary verification.".into())));
                // A read-only planning turn emits its own terminal success.
                let terminal=match outcome{Ok(())=>None,Err(HttpError::Cancelled)=>Some(Event::TurnCancelled{turn_id}),Err(error)=>Some(Event::TurnFailed{turn_id,error:error.to_string()})};
                if let Some(terminal)=terminal{if !write_event(&mut stdout,&mut event_log,&terminal){std::process::exit(1);}}
            },

            Request::RunVerification{basis,advance_after_pass,..}=>{
                let turn_id=next_turn_id;next_turn_id+=1;
                let _active=cancellation.start(turn_id);
                let tools=ToolRegistry::new();
                let label=if advance_after_pass{"Verify and advance accepted milestone"}else{"Run saved verification"};
                if !write_event(&mut stdout,&mut event_log,&Event::TurnStarted{turn_id,prompt:label.into()}){std::process::exit(1);}
                let result=(||->Result<(),HttpError>{
                    if tools.is_desk()||advance_after_pass&&protocol::recovery::has_unresolved(tools.root())||!basis.current(tools.root()){return Err(HttpError::Policy("Verification basis changed or recovery is required before advancement.".into()));}
                    let old=basis.direction.authoritative.as_deref().ok_or_else(||HttpError::Policy("No saved authoritative Direction.".into()))?;
                    let spec=protocol::task_scope::verify_spec(old).ok_or_else(||HttpError::Policy("No valid saved verification check.".into()))?;
                    let command=spec.command.clone();let scratch=turn::scratch_for(Some(&spec));
                    let next=if advance_after_pass{Some(protocol::milestones::advance(old).ok_or_else(||HttpError::Policy("No valid current milestone.".into()))?)}else{None};
                    let mut emit=|event|{if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}};
                    let (passed,_,revision)=turn::run_saved_check(turn_id,1,turn::SavedCheck{command:&command,sandboxed:spec.mode==protocol::task_scope::VerifyMode::Sandboxed,scratch_outputs:&scratch},&tools,&cancel,&mut emit,||basis.current(tools.root()))?;
                    if revision.as_ref()!=Some(&basis.revision){return Err(HttpError::Policy("Verification revision unavailable or changed.".into()));}
                    if !cancellation.begin_finalize(turn_id){return Err(HttpError::Cancelled);}
                    if let Some(content)=next.filter(|_|passed){
                        if !basis.current(tools.root()){return Err(HttpError::Policy("Workspace changed before milestone transition.".into()));}
                        protocol::direction::write_snapshot(tools.root(),&basis.direction,&content).map_err(|err|HttpError::Policy(err.to_string()))?;
                        emit(Event::Direction{text:content});
                        emit(Event::MilestoneAdvanced{turn_id});
                    }
                    Ok(())
                })();
                let terminal=match result{Ok(())=>Event::TurnCompleted{turn_id},Err(HttpError::Cancelled)=>Event::TurnCancelled{turn_id},Err(error)=>Event::TurnFailed{turn_id,error:error.to_string()}};
                if !write_event(&mut stdout,&mut event_log,&terminal){std::process::exit(1);}
            },

            Request::ResumeVerifiedTask{pending_session,task_id,basis,..}=>{
                let turn_id=next_turn_id;next_turn_id+=1;
                let _active=cancellation.start(turn_id);let tools=ToolRegistry::new();
                if !write_event(&mut stdout,&mut event_log,&Event::TurnStarted{turn_id,prompt:"Reverify and finalize the exact interrupted task".into()}){std::process::exit(1);}
                let result=(||->Result<(),HttpError>{
                    if tools.is_desk()||!basis.current(tools.root())||!settings.auto_commit(){return Err(HttpError::Policy("Resume basis changed or auto-commit is disabled.".into()));}
                    let pending=protocol::recovery::Pending::load(tools.root(),&pending_session).filter(|p|p.task_id.as_deref()==Some(task_id.as_str())).ok_or_else(||HttpError::Policy("Exact interrupted task not found.".into()))?;
                    if pending.direction.as_ref()!=Some(&basis.direction){return Err(HttpError::Policy("Saved Direction or verification authority changed since interrupted task.".into()));}
                    let authority=pending.authority.as_ref().ok_or_else(||HttpError::Policy("Original task authority unavailable.".into()))?;
                    let spec=basis.direction.authoritative.as_deref().and_then(protocol::task_scope::verify_spec)
                        .or_else(||pending.local_check.as_ref().filter(|check|pending.check_history_complete&&check.valid()).map(|check|protocol::task_scope::VerifySpec{command:check.command.clone(),mode:protocol::task_scope::VerifyMode::Sandboxed,scratch_outputs:check.scratch_outputs.clone()}))
                        .ok_or_else(||HttpError::Policy("No valid saved verification check.".into()))?;
                    let command=spec.command.clone();let scratch=turn::scratch_for(Some(&spec));
                    let valid=||match authority{
                        protocol::desk::TaskAuthority::Reviewed=>true,
                        protocol::desk::TaskAuthority::Standing{scope}=>scope.validate_authorization(tools.root()).as_ref()==Ok(&command)&&pending.ownership.as_ref().is_some_and(|m|m.owned.keys().all(|p|scope.allows_write(tools.root(),p).is_ok())),
                        protocol::desk::TaskAuthority::Foreground{guard}=>protocol::desk::registered_workspace(tools.root())&&guard.workspace==tools.root().to_string_lossy()&&guard.direction==basis.direction.authoritative&&pending.ownership.as_ref().is_some_and(|m|m.owned.keys().all(|p|guard.allows_path(p))),
                    };
                    if !valid(){return Err(HttpError::Policy("Original task authority changed or revoked.".into()));}
                    let mut task=git::task::Task::resume(tools.root(),&pending).map_err(HttpError::Policy)?;
                    task.attach_checkpoint(pending_session.clone(),pending.clone()).map_err(HttpError::Policy)?;
                    task.checkpoint_stage("Reverifying exact retained task outputs").map_err(HttpError::Policy)?;
                    let mut emit=|event|{if !write_event(&mut stdout,&mut event_log,&event){std::process::exit(1);}};
                    let (passed,_,revision)=turn::run_saved_check(turn_id,1,turn::SavedCheck{command:&command,sandboxed:spec.mode==protocol::task_scope::VerifyMode::Sandboxed,scratch_outputs:&scratch},&tools,&cancel,&mut emit,||valid()&&basis.current(tools.root()))?;
                    if !passed||revision.as_ref()!=Some(&basis.revision){return Err(HttpError::Policy("Saved check failed or revision changed; retained task still needs review.".into()));}
                    if !cancellation.begin_finalize(turn_id){return Err(HttpError::Cancelled);}
                    if !valid()||!basis.current(tools.root()){return Err(HttpError::Policy("Task authority or revision changed before commit.".into()));}
                    match task.commit(&pending.title){
                        Ok(Some((hash,subject)))=>{emit(Event::CommitResult{hash:Some(hash.clone()),subject:Some(subject),error:None});if let Some(committed)=protocol::revision::capture(tools.root()){
                            if committed.head.starts_with(&hash)&&basis.revision.content_fingerprint.is_some()&&committed.content_fingerprint==basis.revision.content_fingerprint{emit(Event::VerificationCommitted{turn_id,tested:basis.revision.clone(),committed});}
                        }},
                        Ok(None)=>return Err(HttpError::Policy("No exact task-owned dirty files remain to commit.".into())),
                        Err(error)=>{emit(Event::CommitResult{hash:None,subject:None,error:Some(error.clone())});return Err(HttpError::Policy(error));}
                    }
                    task.clear_checkpoint().map_err(HttpError::Policy)?;Ok(())
                })();
                let terminal=match result{Ok(())=>Event::TurnCompleted{turn_id},Err(HttpError::Cancelled)=>Event::TurnCancelled{turn_id},Err(error)=>Event::TurnFailed{turn_id,error:error.to_string()}};
                if !write_event(&mut stdout,&mut event_log,&terminal){std::process::exit(1);}
            },

            Request::NewSession => {
                // Close the log this launch was appending to, mint a fresh session
                // directory to append to instead, and drop the conversation so the
                // next turn re-seeds the system prompt. Turn ids keep counting: a new
                // session does not restart them.
                event_log.restart();
                history.clear();

                let session_id = event_log.session_id.clone();
                if !write_event(&mut stdout, &mut event_log, &Event::SessionStarted { session_id }) {
                    std::process::exit(1);
                }
            }

            Request::OpenSession { session_id } => {
                // Close the log this launch was appending to and re-open the chosen
                // past session instead: its recorded lines replay into the conversation, so
                // the next turn continues that session rather than the most recent one.
                // Turn ids keep counting across the switch.
                match event_log.open_existing(&session_id) {
                    Ok(()) => {
                        history = rebuild_history(event_log.replayed());
                        next_turn_id=next_turn_id.max(event_log.next_turn_id());
                        let opened = event_log.session_id.clone();
                        if !write_event(&mut stdout, &mut event_log, &Event::SessionStarted { session_id: opened }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {if !write_live_event(&mut stdout,&Event::SessionOpenFailed{session_id,error:err.to_string()}){std::process::exit(1);}},
                }
            }
            Request::SetDirection { text } => {
                // Persist the direction under the workspace and report it back so the
                // GUI can show the saved direction. A failed write warns on stderr and
                // leaves the previously saved direction in place.
                if let Err(err) = direction::write(&text) {
                    eprintln!("agent-core: failed to save the direction: {err}");
                    continue;
                }
                if !write_event(&mut stdout, &mut event_log, &Event::Direction { text }) {
                    std::process::exit(1);
                }
            }

            Request::ConfigureProvider { base_url, model, api_key, auto_commit, verify_command, director_preset } => {
                if let Err(err) = settings::save_all(&base_url, &model, api_key.as_deref(), auto_commit, verify_command.as_deref(), director_preset.as_deref()) {
                    eprintln!("agent-core: failed to save provider settings: {err}");
                    continue;
                }
                settings = settings::Settings::load();
                if limits.enabled { limits.discover(&settings); }
                if !write_event(&mut stdout, &mut event_log, &Event::Config {
                    base_url: settings.base_url().unwrap_or_default().to_owned(),
                    model: settings.model().unwrap_or_default().to_owned(),
                }) || !write_live_event(&mut stdout, &Event::Preferences {
                    director_preset: settings::workspace_field("director_preset").unwrap_or_default(),
                    verify_command: settings::workspace_field("verify_command").unwrap_or_default(),
                    has_api_key: settings.api_key().is_some(), auto_commit: settings.auto_commit(),
                }) { std::process::exit(1); }
            }
            Request::SetSettings { base_url, model } => {
                if let Err(err) = settings::save(&base_url, &model) {
                    eprintln!("agent-core: failed to save the provider settings: {err}");
                    continue;
                }
                settings = settings::Settings::load();
                if limits.enabled {limits.discover(&settings);}
                if !write_event(
                    &mut stdout,
                    &mut event_log,
                    &Event::Config {
                        base_url: settings.base_url().unwrap_or_default().to_string(),
                        model: settings.model().unwrap_or_default().to_string(),
                    },
                ) {
                    std::process::exit(1);
                }
            }

            Request::GetPreferences | Request::UpdatePreferences { .. } => {
                let discover=limits.enabled || matches!(request,Request::GetPreferences);
                if let Request::UpdatePreferences { api_key, auto_commit, verify_command, director_preset } = request {
                    let base_url = settings.base_url().unwrap_or_default().to_string();
                    let model = settings.model().unwrap_or_default().to_string();
                    if let Err(err) = settings::save_all(&base_url, &model, api_key.as_deref(), auto_commit, verify_command.as_deref(), director_preset.as_deref()) {
                        eprintln!("agent-core: failed to save preferences: {err}");
                        continue;
                    }
                    settings = settings::Settings::load();
                }
                if discover {limits.discover(&settings);}
                if !write_live_event(
                    &mut stdout,
                    &Event::Preferences {
                        director_preset: settings::workspace_field("director_preset").unwrap_or_default(),
                        verify_command: settings::workspace_field("verify_command").unwrap_or_default(),
                        has_api_key: settings.api_key().is_some(),
                        auto_commit: settings.auto_commit(),
                    },
                ) {
                    std::process::exit(1);
                }
            }

            Request::ListChanges | Request::RefreshChanges => {
                emit_worktree_changes(&mut stdout);
            }

            Request::StageFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::stage(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UnstageFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::unstage(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::StageAll => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::stage_all(&root) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UnstageAll => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::unstage_all(&root) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::DiscardFile { path } => {
                if let Ok(root) = std::env::current_dir() {
                    if let Err(err) = git::Worktree::discard_file(&root, &path) {
                        if !write_live_event(
                            &mut stdout,
                            &Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::UndoLastCommit => {
                let event = match std::env::current_dir() {
                    Ok(root) => match git::Worktree::undo_last_commit(&root) {
                        Ok((hash, subject)) => Event::CommitResult {
                            hash: Some(hash),
                            subject: Some(format!("Undid commit: {subject}")),
                            error: None,
                        },
                        Err(err) => Event::CommitResult { hash: None, subject: None, error: Some(err) },
                    },
                    Err(err) => Event::CommitResult {
                        hash: None,
                        subject: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
                emit_worktree_changes(&mut stdout);
            }

            Request::ListFiles => {
                let files = std::env::current_dir()
                    .map(|root| list_workspace_files(&root))
                    .unwrap_or_default();
                if !write_live_event(&mut stdout, &Event::FileTree { files }) {
                    std::process::exit(1);
                }
            }

            Request::ReadFile { path } => {
                let event = match std::env::current_dir() {
                    Ok(root) => read_workspace_file(&root, &path),
                    Err(err) => Event::FileContent {
                        path,
                        content: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
            }

            Request::CommitTask { message } => {
                let event = match std::env::current_dir() {
                    Ok(root) => match git::Worktree::commit_all(&root, &message) {
                        Ok(Some((hash, subject))) => Event::CommitResult {
                            hash: Some(hash),
                            subject: Some(subject),
                            error: None,
                        },
                        Ok(None) => Event::CommitResult {
                            hash: None,
                            subject: None,
                            error: Some("Nothing to commit (working tree clean or not a git repo)".to_string()),
                        },
                        Err(err) => Event::CommitResult { hash: None, subject: None, error: Some(err) },
                    },
                    Err(err) => Event::CommitResult {
                        hash: None,
                        subject: None,
                        error: Some(format!("no working directory: {err}")),
                    },
                };
                if !write_live_event(&mut stdout, &event) {
                    std::process::exit(1);
                }
            }

            Request::TerminalInput { .. } => unreachable!("routed by the stdin reader"),

            Request::StartDiscovery { prompt, fresh_context, mode } => {
                let turn_id = next_turn_id;
                next_turn_id += 1;

                let director = match settings.for_discovery() {
                    Ok(settings) => settings,
                    Err(error) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error }) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let client = match ChatClient::from_settings(&director) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();
                let _active_turn = cancellation.start(turn_id);

                if fresh_context {
                    history.clear();
                }
                let active_limits = if director == settings {
                    &mut limits
                } else {
                    if director_limits.as_ref().is_none_or(|(saved, l)| saved != &director || l.enabled != limits.enabled) {
                        let mut catalog = limits::Limits::default();
                        if limits.enabled { catalog.discover_director(&director); }
                        director_limits = Some((director, catalog));
                    }
                    &mut director_limits.as_mut().unwrap().1
                };

                let outcome = turn::run_turn(
                    turn::Turn {
                        turn_id, prompt: &prompt, images: &[], messages: &mut history,
                        byte_budget, limits:active_limits, client: &client, tools: &tools, cancel: &cancel,
                        read_only: true, planning_mode:Some(mode), task: None, scope: None, direct_guard:None, caller_settings:None, interactive_desk:false,invocation_id:invocation_id.as_deref(),desk_active_work:&[],desk_dialogue:&desk_intent::Dialogue::default(),desk_session_id:None,temporary_verify:None,
                    },
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    &mut |_| false,
                    &mut |_,_|Err(HttpError::Policy("No foreground host in discovery".into())),
                );

                match outcome {
                    Err(HttpError::Cancelled) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnCancelled { turn_id }) {
                            std::process::exit(1);
                        }
                    }
                    Err(err) => {
                        if !write_event(&mut stdout, &mut event_log, &Event::TurnFailed { turn_id, error: err.to_string() }) {
                            std::process::exit(1);
                        }
                    }
                    Ok(()) => {}
                }
            }

            Request::StartDeskTurn { .. } | Request::StartTurn { .. } => unreachable!("normalized conversation turn"),
            Request::StartTurnWithImages { prompt,images } => {
                let mut desk_dialogue=desk_intent::Dialogue::default();
                if interactive_desk && std::env::current_dir().ok().is_some_and(|p|protocol::desk::is_desk(&p)) {
                    if let Some(dir)=sessions_dir(){
                        let lines=read_lines(&dir.join(&event_log.session_id).join("events.ndjson"));
                        desk_dialogue=desk_intent::Dialogue::from_events(&lines);
                        if let Some(root)=protocol::desk::root(){desk_dialogue.bind_pending_displays(&root,&event_log.session_id);}
                        history=desk_dialogue.primary_history();
                    }
                }
                let turn_id = next_turn_id;
                next_turn_id += 1;

                // The launch's resolved settings drive this turn, the ones the launch
                // reported before the first turn went out.
                let client = match ChatClient::from_settings(&settings) {
                    Ok(client) => client,
                    Err(err) => {
                        eprintln!("agent-core: turn {turn_id} not started: {err}");
                        if !write_event(
                            &mut stdout,
                            &mut event_log,
                            &Event::TurnFailed { turn_id, error: err.to_string() },
                        ) {
                            std::process::exit(1);
                        }
                        continue;
                    }
                };
                let tools = ToolRegistry::new();

                // A stale cancellation must not abort the next turn.
                let _active_turn = cancellation.start(turn_id);

                let desk_session_id=event_log.session_id.clone();
                let outcome = turn::run_turn(
                    turn::Turn {
                        turn_id, prompt: &prompt, images: &images, messages: &mut history,
                        byte_budget, limits:&mut limits, client: &client, tools: &tools, cancel: &cancel,
                        read_only: false, planning_mode:None, task: None, scope: None, direct_guard:None, caller_settings:Some(&settings), interactive_desk,invocation_id:invocation_id.as_deref(),desk_active_work:&desk_active_work,desk_dialogue:&desk_dialogue,desk_session_id:Some(&desk_session_id),temporary_verify:None,
                    },
                    &mut |event| {
                        if !write_event(&mut stdout, &mut event_log, &event) {
                            std::process::exit(1);
                        }
                    },
                    // A destructive tool blocks here until the GUI answers its call.
                    &mut |call_id: &str| -> bool { await_approval(&answers, call_id) },
                    &mut |id,deadline|await_desk_action(&answers,id,deadline,&cancel)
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
    // Drain a scripted shell's final output on EOF. Explicit Shutdown exits immediately.
    let _ = terminal_worker.join();
}

/// Cancel only the exact active turn. Reset, publish, and cancel under one lock:
/// a late cancellation for a completed turn cannot race the next turn's reset.
#[derive(Default)]
struct TurnCancellation {
    active: Mutex<Option<u64>>,
    flag: Arc<AtomicBool>,
}
struct ActiveTurn<'a> { cancellation: &'a TurnCancellation, id: u64 }
impl TurnCancellation {
    fn start(&self, id: u64) -> ActiveTurn<'_> {
        let mut active = self.active.lock().expect("active turn lock");
        self.flag.store(false, Ordering::SeqCst);
        *active = Some(id);
        ActiveTurn { cancellation: self, id }
    }
    fn begin_finalize(&self, id: u64) -> bool {
        let mut active = self.active.lock().expect("active turn lock");
        if *active != Some(id) || self.flag.load(Ordering::SeqCst) { return false; }
        *active = None;
        true
    }
    fn request(&self, id: u64) -> bool {
        let active = self.active.lock().expect("active turn lock");
        if *active != Some(id) { return false; }
        self.flag.store(true, Ordering::SeqCst);
        true
    }
}
impl Drop for ActiveTurn<'_> {
    fn drop(&mut self) {
        let mut active = self.cancellation.active.lock().expect("active turn lock");
        if *active == Some(self.id) { *active = None; }
    }
}

/// Read NDJSON requests from stdin on its own thread so a turn in flight cannot
/// block the next request: `Cancel` raises `cancel`, an `ApprovalResponse` goes to
/// `approvals` for the turn that is waiting on it, and every other request is
/// forwarded over the channel. Closing stdin ends the thread, which drops both
/// senders, and reports `StdinClosed` so the receive loop finishes once any terminal
/// it started has exited; a tool still waiting for its answer is denied.
fn spawn_request_reader(requests: mpsc::Sender<Request>, tty: mpsc::Sender<terminal::TerminalEvent>, approvals: mpsc::Sender<Request>, cancellation: Arc<TurnCancellation>) {
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut refresh = None;
        for line in stdin.lock().lines() {
            let line = match line {
                Ok(line) => line,
                Err(err) => {
                    eprintln!("agent-core: failed to read stdin: {err}");
                    let _ = tty.send(terminal::TerminalEvent::StdinClosed);
                    return;
                }
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            match Request::from_line(line) {
                Ok(Request::Cancel { turn_id }) => {
                    if cancellation.request(turn_id) {
                        eprintln!("agent-core: cancelling turn {turn_id}");
                    } else {
                        eprintln!("agent-core: ignoring cancellation for inactive turn {turn_id}");
                    }
                }
                Ok(Request::RefreshChanges) => {
                    // Keep the stdin reader available for Stop. At most one pending
                    // refresh is needed even when several focus events arrive.
                    let tx = refresh.get_or_insert_with(|| {
                        let (tx, rx) = mpsc::sync_channel::<()>(1);
                        thread::spawn(move || {
                            while rx.recv().is_ok() {
                                emit_worktree_changes(&mut io::stdout());
                            }
                        });
                        tx
                    });
                    let _ = tx.try_send(());
                }
                Ok(Request::TerminalInput { text }) => {
                    if tty.send(terminal::TerminalEvent::Input(text)).is_err() { return; }
                }
                Ok(request @ (Request::ApprovalResponse { .. } | Request::DeskActionResponse{..})) => {
                    // The waiting turn takes this off `approvals`; a send failing means it
                    // already stopped waiting, so nothing is left to answer.
                    if approvals.send(request).is_err() {
                        return;
                    }
                }
                Ok(request) => {
                    if requests.send(request).is_err() {
                        return;
                    }
                }
                Err(err) => eprintln!("agent-core: malformed request: {err}"),
            }
        }

        // stdin closed: tell the loop no further requests will arrive, so it can
        // finish once any terminal it started has reported its exit.
        let _ = tty.send(terminal::TerminalEvent::StdinClosed);
    });
}

/// Wait for the answer to one tool call: `true` only when a matching
/// `ApprovalResponse` says it is approved. Anything else denies it — an answer for a
/// different call, or stdin closing while the GUI never answered — so a tool cannot
/// run on the strength of a guess.
fn await_desk_action(answers:&mpsc::Receiver<Request>,id:&str,deadline:u64,cancel:&http::CancelFlag)->Result<String,HttpError>{
    loop {
        if cancel.load(std::sync::atomic::Ordering::SeqCst){return Err(HttpError::Cancelled);}
        if protocol::desk::host_deadline_ms()>=deadline{return Err(HttpError::Policy("Desk host did not confirm the action; no success assumed".into()));}
        match answers.recv_timeout(std::time::Duration::from_millis(50)){
            Ok(Request::DeskActionResponse{proposal_id,outcome}) if proposal_id==id=>return Ok(outcome),
            Ok(_)=>continue,
            Err(mpsc::RecvTimeoutError::Timeout)=>continue,
            Err(mpsc::RecvTimeoutError::Disconnected)=>return Err(HttpError::Policy("Desk host disconnected before confirming the action".into())),
        }
    }
}

fn await_approval(answers: &mpsc::Receiver<Request>, call_id: &str) -> bool {
    match answers.recv() {
        Ok(Request::ApprovalResponse { call_id: answered, approved }) if answered == call_id => approved,
        Ok(other) => {
            eprintln!("agent-core: ignoring an answer that does not match {call_id:?}: {other:?}");
            false
        }
        // stdin closed with the question unanswered.
        Err(_) => false,
    }
}

/// Write one event as a newline-delimited JSON line and flush it immediately,
/// mirroring the same line into the session event log in the same order.
fn write_event(out: &mut impl Write, event_log: &mut SessionLog, event: &Event) -> bool {
    if matches!(event,Event::ContextUsage{..}) {return write_live_event(out,event);}
    let line = match event.to_line() {
        Ok(line) => line,
        Err(err) => {
            eprintln!("agent-core: failed to serialize event: {err}");
            return false;
        }
    };
    if matches!(event,Event::DeskProjectLookup{..}){
        if let Err(error)=event_log.record_durable(&line){eprintln!("Project lookup receipt could not be preserved: {error}");return false;}
    }else{event_log.record(&line);}
    event_log.record_linked_run(event);
    if out.write_all(format!("{line}\n").as_bytes()).is_err() || out.flush().is_err() {
        eprintln!("agent-core: failed to write stdout");
        return false;
    }
    true
}

/// Write a live workspace event to stdout without recording it in the session transcript log.
fn write_live_event(out: &mut impl Write, event: &Event) -> bool {
    let line = match event.to_line() {
        Ok(line) => line,
        Err(err) => {
            eprintln!("agent-core: failed to serialize live event: {err}");
            return false;
        }
    };
    if out.write_all(format!("{line}\n").as_bytes()).is_err() || out.flush().is_err() {
        eprintln!("agent-core: failed to write stdout");
        return false;
    }
    true
}

fn emit_worktree_changes(out: &mut impl Write) {
    let event = match std::env::current_dir() {
        Ok(root) => match git::Worktree::changes(&root) {
            Ok(list) => Event::WorktreeChanges {
                changes: list
                    .into_iter()
                    .map(|c| WorktreeChange {
                        path: c.path,
                        diff: c.diff,
                        status: c.status,
                        staged: c.staged,
                    })
                    .collect(),
                error: None,
            },
            Err(err) => Event::WorktreeChanges { changes: Vec::new(), error: Some(err) },
        },
        Err(err) => Event::WorktreeChanges {
            changes: Vec::new(),
            error: Some(format!("no working directory: {err}")),
        },
    };
    if !write_live_event(out, &event) {
        std::process::exit(1);
    }
}

fn list_workspace_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_rel_files(root, root, &mut files, 5000);
    files.sort();
    files
}

fn collect_rel_files(root: &Path, dir: &Path, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for path in children {
        if out.len() >= limit {
            break;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.')
                || matches!(name, "target" | "node_modules" | "Library" | "Applications" | "Movies" | "Music" | "Pictures")
            {
                continue;
            }
        }
        if path.is_dir() {
            collect_rel_files(root, &path, out, limit);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.display().to_string());
            }
        }
    }
}

fn read_workspace_file(root: &Path, rel: &str) -> Event {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.split('/').any(|p| p == "..") {
        return Event::FileContent {
            path: rel.to_string(),
            content: None,
            error: Some("invalid workspace-relative path".to_string()),
        };
    }
    let full = root.join(trimmed);
    match std::fs::read(&full) {
        Ok(bytes) => {
            if bytes.len() > 256 * 1024 {
                let slice = String::from_utf8_lossy(&bytes[..256 * 1024]).into_owned();
                Event::FileContent {
                    path: trimmed.to_string(),
                    content: Some(format!("{slice}\n\n… [truncated at 256 KB]")),
                    error: None,
                }
            } else {
                Event::FileContent {
                    path: trimmed.to_string(),
                    content: Some(String::from_utf8_lossy(&bytes).into_owned()),
                    error: None,
                }
            }
        }
        Err(err) => Event::FileContent {
            path: trimmed.to_string(),
            content: None,
            error: Some(err.to_string()),
        },
    }
}
/// Append-only NDJSON record of every event the process emits, kept under
/// `.pi/sessions/<session-id>/events.ndjson` beneath the workspace root (the
/// process working directory). Stdout stays authoritative: if the log cannot
/// be opened, or a later append fails, agent-core warns on stderr and
/// continues without it.
///
/// A launch appends to the most recent existing session directory instead of
/// minting a new one, and hands back the lines that session already recorded so
/// they can be replayed into the conversation history.
struct SessionLog {
    linked:Option<protocol::action_history::Run>,
    session_id: String,
    /// True when an existing session was resumed rather than minted.
    resumed: bool,
    file: Option<std::fs::File>,
    /// The resumed session's recorded lines, empty for a fresh session.
    replayed: Vec<String>,
}

impl SessionLog {
    /// Resume the most recent session directory under `.pi/sessions/`, opening its
    /// `events.ndjson` for appending, or mint a new session id when there is none.
    fn open() -> Self {
        let Some(sessions_dir) = sessions_dir() else {
            return SessionLog { linked:None, session_id: String::new(), resumed: false, file: None, replayed: Vec::new() };
        };

        match latest_session(&sessions_dir) {
            Some(session_id) => {
                let log = sessions_dir.join(&session_id).join("events.ndjson");
                let replayed = read_lines(&log);
                let file = match std::fs::OpenOptions::new().append(true).open(&log) {
                    Ok(file) => Some(file),
                    Err(err) => {
                        eprintln!("agent-core: session {session_id} event log unavailable: {err}");
                        None
                    }
                };
                SessionLog { linked:None, session_id, resumed: true, file, replayed }
            }
            // Nothing recorded yet in this workspace: mint the launch's first session.
            None => mint(&sessions_dir),
        }
    }

    /// Close the session this launch was appending to and start appending to a
    /// freshly minted session instead. Without a working directory there is nowhere
    /// to mint, so the log this launch already has stays in place.
    fn restart(&mut self) {
        let Some(sessions_dir) = sessions_dir() else {
            eprintln!("agent-core: new session unavailable: no working directory");
            return;
        };

        *self = mint(&sessions_dir);
    }

    fn record_linked_run(&mut self,event:&Event){
        use protocol::action_history::{Run,Check,RunPhase};
        let mut write=false;
        match event{
            Event::DeskDispatchLinked{proposal_id,action,turn_id,session_id,mode}=>{
                let Some(workspace)=std::env::current_dir().ok().map(|p|p.display().to_string())else{return};
                self.linked=Some(Run{proposal_id:proposal_id.clone(),workspace:workspace.clone(),session:session_id.clone(),turn:*turn_id,action:*action,phase:RunPhase::Requested,at:protocol::evidence::now(),check:None,commit:None,commit_error:None,workflow_end:None,discovery_mode:*mode,discovery_basis:(mode.is_some()||*action==protocol::desk::DispatchAction::Verify).then(||protocol::action_history::DiscoveryBasis::capture(std::path::Path::new(&workspace))).flatten()});
                write=true;
            }
            Event::TurnStarted{turn_id,..}=>if let Some(run)=self.linked.as_mut().filter(|r|r.turn==*turn_id){run.phase=RunPhase::Started;write=true;},
            Event::PlanningResult{turn_id,result:protocol::planning::Result::Work{..}} if self.linked.is_none()=>{
                let Some(path)=std::env::current_dir().ok().filter(|p|!protocol::desk::is_desk(p))else{return;};
                let Some(basis)=protocol::action_history::DiscoveryBasis::capture(&path)else{return;};
                self.linked=Some(Run{proposal_id:format!("local-proposal-{}-{turn_id}",self.session_id),workspace:path.to_string_lossy().into_owned(),session:self.session_id.clone(),turn:*turn_id,action:protocol::desk::DispatchAction::Task,phase:RunPhase::Started,at:protocol::evidence::now(),check:None,commit:None,commit_error:None,workflow_end:None,discovery_mode:Some(protocol::planning::Mode::Work),discovery_basis:Some(basis)});
                write=true;
            },

            Event::VerificationObserved{turn_id,command,passed,revision,..}=>if let Some(run)=self.linked.as_mut().filter(|r|r.turn==*turn_id){run.check=Some(Check{command:Some(command.clone()),passed:Some(*passed),revision:revision.clone(),committed_revision:None});write=true;},
            Event::VerificationSkipped{turn_id,..}=>if let Some(run)=self.linked.as_mut().filter(|r|r.turn==*turn_id){run.check=Some(Check{command:None,passed:None,revision:None,committed_revision:None});write=true;},
            Event::CommitResult{hash,error,..}=>if let Some(run)=self.linked.as_mut(){run.commit=hash.clone();run.commit_error=error.clone();write=true;},
            Event::VerificationCommitted{turn_id,tested,committed}=>if let Some(run)=self.linked.as_mut().filter(|r|r.turn==*turn_id){
                if let Some(check)=run.check.as_mut().filter(|c|c.revision.as_ref()==Some(tested)){check.committed_revision=Some(committed.clone());write=true;}
            },
            Event::TurnCompleted{turn_id}|Event::TurnCancelled{turn_id}|Event::TurnFailed{turn_id,..}=>if let Some(run)=self.linked.as_mut().filter(|r|r.turn==*turn_id){
                run.phase=match event{Event::TurnCompleted{..}=>RunPhase::Finished,Event::TurnCancelled{..}=>RunPhase::Cancelled,_=>RunPhase::Failed};write=true;
            },
            _=>{},
        }
        if write{
            if let (Some(root),Some(run))=(protocol::desk::root(),self.linked.as_mut()){
                run.at=protocol::evidence::now();
                if let Err(e)=protocol::action_history::record_run(&root,run){eprintln!("Desk outcome journal unavailable: {e}");}
            }
        }
        if matches!(event,Event::TurnCompleted{..}|Event::TurnFailed{..}|Event::TurnCancelled{..}){self.linked=None;}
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

    fn record_durable(&mut self,line:&str)->io::Result<()>{
        let file=self.file.as_mut().ok_or_else(||io::Error::other("Session log unavailable"))?;
        writeln!(file,"{line}")?;file.sync_data()
    }

    fn next_turn_id(&self)->u64{
        self.replayed.iter().filter_map(|line|serde_json::from_str::<Value>(line).ok()?.get("turn_id")?.as_u64()).max().unwrap_or(0).saturating_add(1)
    }
    /// The event lines this launch inherits, empty for a fresh session.
    fn replayed(&self) -> &[String] {
        &self.replayed
    }
    /// Close the session this launch is appending to and re-open the chosen past
    /// session instead: its recorded lines replay into the conversation history, and
    /// its `events.ndjson` re-opens for appending. Fails when the session directory
    /// does not exist under `.pi/sessions/` or there is no working directory.
    fn open_existing(&mut self, session_id: &str) -> Result<(), String> {
        let sessions_dir = sessions_dir().ok_or_else(|| "no working directory".to_string())?;
        *self = open_session_dir(&sessions_dir, session_id)?;
        Ok(())
    }
}

/// `.pi/sessions/` beneath the workspace root (the process working directory), or
/// `None` when there is no working directory to hang it under.
fn sessions_dir() -> Option<PathBuf> {
    match std::env::current_dir() {
        Ok(root) => Some(protocol::desk::sessions(&root)),
        Err(err) => {
            eprintln!("agent-core: session event log unavailable: no working directory ({err})");
            None
        }
    }
}

/// Re-open one existing session directory under `sessions_dir`: read back its recorded
/// lines for replay and open its `events.ndjson` for appending. Fails when the id does
/// not name a directory under `sessions_dir`, or would escape it.
fn open_session_dir(sessions_dir: &Path, session_id: &str) -> Result<SessionLog, String> {
    // The id names one directory under `.pi/sessions/`; a path separator or `..`
    // would let it escape that directory.
    if session_id.is_empty() || session_id.contains('/') || session_id.contains("..") {
        return Err(format!("not a session id: {session_id:?}"));
    }

    let dir = sessions_dir.join(session_id);
    if !dir.is_dir() {
        return Err(format!("no session directory {}", dir.display()));
    }

    let log = dir.join("events.ndjson");
    let replayed = read_lines(&log);
    let file = match std::fs::OpenOptions::new().append(true).open(&log) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("agent-core: session {session_id} event log unavailable: {err}");
            None
        }
    };

    Ok(SessionLog { linked:None, session_id: session_id.to_string(), resumed: true, file, replayed })
}

/// Create one fresh session directory under `sessions_dir` and open its log for
/// appending.
///
/// Session ids carry millisecond precision plus the process id, so two sessions
/// minted inside the same millisecond would otherwise claim one directory; wait it
/// out, and number the id after enough retries so a frozen clock cannot hang here.
fn mint(sessions_dir: &Path) -> SessionLog {
    const MAX_MINT_ATTEMPTS: u32 = 10;
    let mut session_id = crate::session_id();
    let mut attempts = 0;

    while sessions_dir.join(&session_id).exists() {
        attempts += 1;
        std::thread::sleep(std::time::Duration::from_millis(1));
        session_id = crate::session_id();

        if attempts >= MAX_MINT_ATTEMPTS {
            session_id = format!("{session_id}-r{attempts}");
            break;
        }
    }

    let dir = sessions_dir.join(&session_id);
    let file = match std::fs::create_dir_all(&dir).and_then(|_| std::fs::OpenOptions::new().append(true).create_new(true).open(dir.join("events.ndjson"))) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("agent-core: session {session_id} event log unavailable: {err}");
            None
        }
    };

    SessionLog { linked:None, session_id, resumed: false, file, replayed: Vec::new() }
}


/// Name of the most recent session directory under `sessions_dir`, or `None`
/// when the workspace has none yet. Session ids begin with a UTC stamp, so the
/// lexicographically greatest directory name is the most recent session.
fn latest_session(sessions_dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(sessions_dir).ok()?;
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

/// Read one session log back as its recorded NDJSON lines. A session directory
/// without a log replays as an empty history, so the launch still appends to it.
fn read_lines(path: &Path) -> Vec<String> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) => {
            eprintln!("agent-core: failed to read the session event log {}: {err}", path.display());
            return Vec::new();
        }
    };

    contents.lines().filter(|line| !line.trim().is_empty()).map(str::to_string).collect()
}

/// Seed the system prompt at the front of a resumed history: replaying events
/// rebuilds the conversation but never sees the prompt the first turn was given.
/// A fresh session keeps its history empty and `turn::run_turn` seeds it.
fn seed_system_prompt(history: &mut Vec<Value>) {
    if history.iter().any(|message| message["role"] == "system") {
        return;
    }

    history.insert(0, json!({
        "role": "system",
        "content": turn::system_prompt(&ToolRegistry::new(), direction::read().as_deref()),
    }));
}

/// Rebuild the conversation history a session's recorded event lines describe.
///
/// `turn_started.prompt` becomes the user message, consecutive
/// `assistant_delta` texts concatenate into one assistant message, and a
/// `tool_call` together with its `tool_result` becomes an assistant `tool_calls`
/// entry followed by the matching `tool` message.
///
/// A turn that ended cancelled or failed keeps its user prompt and loses the
/// half-finished reply it never completed; a log that stops mid-turn is treated
/// the same way, since the process died before reporting how far it got.
fn rebuild_history(lines: &[String]) -> Vec<Value> {
    let mut history: Vec<Value> = Vec::new();
    let mut turn: Option<TurnReplay> = None;
    // A native temporary verification is a separate read-only execution,
    // not ordinary workspace dialogue. Its exact human origin, generated
    // test files, command/argv, source reads and diagnostics remain local
    // audit evidence and must never be reconstructed for a later provider.
    // Scan typed links first, including interrupted or later-linked records.
    let temporary_turns:std::collections::BTreeSet<_>=lines.iter().filter_map(|line|match serde_json::from_str::<Event>(line).ok()?{
        Event::DeskDispatchLinked{turn_id,action:protocol::desk::DispatchAction::Verify,mode:Some(protocol::planning::Mode::Verification),..}=>Some(turn_id),
        _=>None,
    }).collect();

    for line in lines {
        let event = match serde_json::from_str::<Event>(line) {
            Ok(event) => event,
            Err(err) => {
                eprintln!("agent-core: ignoring a malformed session line: {err}");
                continue;
            }
        };

        match event {
            Event::TurnStarted { prompt, turn_id } => {
                if temporary_turns.contains(&turn_id){turn=None;continue;}
                // Any reply the previous turn left unreported is dropped, and its
                // prompt stays in the history.
                turn = Some(TurnReplay { text: String::new(), calls: Vec::new(), messages: Vec::new() });
                history.push(json!({ "role": "user", "content": prompt }));
            }
            Event::DeskReaction { emoji, .. } => {if let Some(current)=turn.as_mut(){current.text.push_str(&emoji);}},
            Event::AssistantDelta { text, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.text.push_str(&text);
                }
            }
            // Harness checks are visible activity, not model-issued function calls.
            Event::ToolCall { name, .. } | Event::ToolResult { name, .. } if name == "verify" => {}
            Event::ToolCall { call_id, name, input, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.calls.push(ToolCall { id: call_id, name, arguments: input });
                }
            }
            Event::ToolResult { call_id, output, .. } => {
                if let Some(current) = turn.as_mut() {
                    current.record_result(&call_id, &output);
                }
            }
            Event::TurnCompleted { .. } => {
                if let Some(current) = turn.take() {
                    history.extend(current.finish());
                }
            }
            // No final answer, so no reply to replay: the prompt stays, the
            // half-finished turn does not.
            Event::TurnCancelled { .. } | Event::TurnFailed { .. } => turn = None,

            // An approval question carries no conversation either: the call and its
            // result around it are what the history needs.
            Event::ApprovalRequest { .. } => {}

            // A proposal question, a changed-files report, and a per-file diff carry no
            // conversation either: they belong to the window's review, not the chat history.
            Event::MilestoneAdvanced{..} | Event::PlanningResult{..} | Event::Proposal { .. } | Event::DeskProposal { .. } | Event::DeskDecision { .. } | Event::DeskEffectRequested{..} | Event::DeskActionRequested { .. } | Event::DeskStopRequested{..} | Event::DeskAnswerRequested{..} | Event::DeskForegroundUser{..} | Event::DeskProjectLookup{..} | Event::DeskConversationAssessed{..} | Event::DeskJobOutcome { .. } | Event::DeskSavedCheckShown { .. } | Event::FilesChanged { .. } | Event::FileDiff { .. } | Event::TemporaryCheckDiagnosis{..} => {}

            // A session boundary carries no conversation: the log it opens is the one
            // being rebuilt, so replaying it adds nothing.
            Event::SessionStarted { .. } => {}

            // The saved direction belongs to the window's display, not the chat
            // history: the system prompt carries it into every turn.
            Event::Direction { .. } => {}

            // The launch's provider report belongs to the window's settings, not the
            // conversation: replaying it adds no message.
            Event::Config { .. } => {}

            // The terminal's screen and its lifetime belong to the terminal pane, not
            // the conversation: replaying them adds no message.
            Event::TerminalStarted
            | Event::SessionOpenFailed { .. }
            | Event::TerminalOutput { .. }
            | Event::TerminalExited { .. }
            | Event::ReasoningDelta { .. }
            | Event::ToolStreaming { .. }
            | Event::WorktreeChanges { .. }
            | Event::DeskDispatchLinked { .. }
            | Event::VerificationCommitted { .. }
            | Event::VerificationSkipped { .. }
            | Event::VerificationObserved { .. }
            | Event::CommitResult { .. }
            | Event::ContextUsage { .. }
            | Event::Preferences { .. }
            | Event::FileTree { .. }
            | Event::FileContent { .. }
            | Event::DeskTrustedCheckDecision { .. }
            | Event::PlanUpdated { .. } => {}
        }
    }

    history
}

/// One turn's events folded into chat-completions messages while a session is
/// replayed. `text` and `calls` hold the assistant message under assembly; a tool
/// result settles it first so its `tool` messages follow those `tool_calls`.
struct TurnReplay {
    text: String,
    calls: Vec<ToolCall>,
    messages: Vec<Value>,
}

impl TurnReplay {
    /// Record one tool result: settle the assistant message that asked for the
    /// tools, then append the `tool` message carrying this call's output.
    fn record_result(&mut self, call_id: &str, output: &str) {
        let assistant = self.drain_assistant();
        self.messages.extend(assistant);
        self.messages.push(json!({ "role": "tool", "tool_call_id": call_id, "content": output }));
    }

    /// Every message this completed turn ends with, including the final reply.
    fn finish(mut self) -> Vec<Value> {
        let assistant = self.drain_assistant();
        self.messages.extend(assistant);
        self.messages
    }

    /// Take the assistant message under assembly, if anything was streamed or
    /// requested, and leave the next one empty.
    fn drain_assistant(&mut self) -> Option<Value> {
        if self.text.is_empty() && self.calls.is_empty() {
            return None;
        }

        let mut message = json!({ "role": "assistant" });
        if !self.text.is_empty() {
            message["content"] = json!(self.text.clone());
        }
        if !self.calls.is_empty() {
            message["tool_calls"] =
                Value::Array(self.calls.iter().map(ToolCall::to_message).collect());
        }

        self.text.clear();
        self.calls.clear();
        Some(message)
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

    #[test]
    fn a_matching_answer_decides_the_tool() {
        let (sent, answers) = mpsc::channel::<Request>();
        sent.send(Request::ApprovalResponse { call_id: "call_write_1".into(), approved: true }).unwrap();
        assert!(await_approval(&answers, "call_write_1"));

        // An answer for a different call is not this call's approval.
        sent.send(Request::ApprovalResponse { call_id: "call_write_2".into(), approved: true }).unwrap();
        assert!(!await_approval(&answers, "call_write_1"), "an answer for another call denies");
    }

    #[test]
    fn a_closed_stdin_denies_the_tool() {
        let (sent, answers) = mpsc::channel::<Request>();
        drop(sent);

        assert!(!await_approval(&answers, "call_write_1"), "no answer means no run");
    }
}

#[test]
fn cancellation_and_task_closeout_have_one_ordered_boundary() {
    let c=TurnCancellation::default();
    {let _active=c.start(1);assert!(c.request(1));assert!(!c.begin_finalize(1));}
    {let _active=c.start(2);assert!(!c.request(1));assert!(c.begin_finalize(2));assert!(!c.request(2));assert!(!c.flag.load(Ordering::SeqCst));}
}

#[test]
fn foreground_host_receipt_matches_exact_action_and_cancels(){
    let (sender,answers)=std::sync::mpsc::channel();
    let cancel=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    sender.send(protocol::Request::DeskActionResponse{proposal_id:"old-action".into(),outcome:"stale".into()}).unwrap();
    sender.send(protocol::Request::DeskActionResponse{proposal_id:"new-action".into(),outcome:"actual effect".into()}).unwrap();
    assert_eq!(await_desk_action(&answers,"new-action",protocol::desk::host_deadline_ms()+1000,&cancel).unwrap(),"actual effect");
    cancel.store(true,std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(await_desk_action(&answers,"next-action",protocol::desk::host_deadline_ms()+1000,&cancel),Err(HttpError::Cancelled)));
    cancel.store(false,std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(await_desk_action(&answers,"expired",protocol::desk::host_deadline_ms(),&cancel),Err(HttpError::Policy(_))));
}
