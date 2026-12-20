//! The transcript the window renders: one row per prompt, streamed assistant
//! text, each tool call or result, each Decision Card the agent asks the operator to
//! answer, and any turn that failed. The provider settings the agent resolved are not rows:
//! they are the window's status pill.
//!
//! A card remembers the answer it got, so a repaint shows what was chosen instead of
//! buttons that can be pressed a second time.


use protocol::Event;

/// One visible line group of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// The prompt the agent started a turn with.
    Prompt(String),
    /// Assistant text, grown by appending every [`Event::AssistantDelta`].
    Assistant(String),
    /// Streamed model reasoning/thinking text, shown in a collapsible disclosure.
    Reasoning(String),
    /// A tool the agent asked to run, with its raw arguments.
    ToolCall { name: String, input: String },
    /// What that tool returned.
    ToolResult { name: String, output: String },
    /// One file a turn replaced: the unified diff of its old and new contents, which the
    /// web view pane renders as a single-column, line-tinted review block.
    Diff { path: String, diff: String },
    /// A turn that could not finish, with the agent's failure reason.
    Failure { error: String },
    /// A turn abandoned on request (`turn_cancelled`), distinct from a failure.
    Cancelled,
    /// A destructive tool call the agent is blocked on, shown as an Allow/Deny Decision
    /// Card carrying the call id its answer is paired with.
    Approval { turn_id: u64, call_id: String, name: String, input: String, decision: Option<Decision> },
    /// A task the model proposed, shown as an Accept/Decline Decision Card.
    Proposal { turn_id: u64, title: String, description: String, decision: Option<Decision> },
    Planning {turn_id:u64,result:protocol::planning::Result,decision:Option<Decision>},
    DeskProposal { proposal_id: String, proposal: protocol::desk::Proposal, outcome: Option<String> },
    DeskReaction(String),
    DeskOutcome(String),
    /// A native foreground receipt presented as an ordinary conversational reply.
    /// Separate from streamed assistant text and technical/late outcome cards.
    DeskAcknowledgment(String),
    DeskJobOutcome{proposal_id:String,text:String,headline:Option<String>,artifacts:Option<protocol::evidence::RecordedArtifacts>},
    /// The workspace's saved direction, reported by the agent at launch and after
    /// the operator sets a new one.
    Direction(String),
}

/// The operator's answer on one Decision Card, recorded on its row so the pane shows
/// what was chosen rather than buttons that can be pressed a second time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Accept the proposed task: the agent runs it as a fresh-context turn.
    Accept,
    /// Decline the proposed task: nothing runs and the agent is not waiting on it.
    Decline,
    /// Allow the tool call: the agent runs it.
    Allow,
    /// Deny the tool call: the agent is told the call was refused.
    Deny,
}

/// Rows accumulated from the agent's events, in arrival order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    rows: Vec<Row>,
    last_prompt_turn: Option<u64>,
    direct_effects: std::collections::BTreeMap<String,ForegroundAck>,
    direct_receipts: std::collections::BTreeMap<String,String>,
    saved_check_errors: std::collections::BTreeMap<String,String>,
}

#[derive(Debug,Clone,PartialEq)]
enum ForegroundAck { Dispatch{action:protocol::desk::DispatchAction,workspace:String,name:String,followup:bool}, Create{workspace:String,name:String,objective:bool}, Register{workspace:String,name:String}, Verify{name:String}, Other }
fn foreground_ack(effect:&ForegroundAck,outcome:&str)->String{
    use protocol::desk::DispatchAction;
    if let ForegroundAck::Create{workspace,name,objective}=effect{
        if *objective&&outcome==format!("Created and registered {workspace}. Dispatched {} to {name}",DispatchAction::Complete.label()){
            return format!("I've created {name} and started building it. I'll let you know how it goes.");
        }
        if !objective&&outcome==format!("Created and registered {workspace}; Git initialized and Direction saved."){
            return format!("I've created {name}. It's ready for us to work on.");
        }
    }
    if let ForegroundAck::Dispatch{action,name,..}=effect{
            if outcome==format!("Dispatched {} to {}",action.label(),name){
                return match action{
                    DispatchAction::Complete|DispatchAction::Task|DispatchAction::Auto=>format!("I've handed the work to {name}. I'll let you know how it goes."),
                    DispatchAction::Build|DispatchAction::Maintain=>format!("I've asked {name}'s worker to look into this. I'll report back with what it finds."),
                    DispatchAction::Verify=>format!("I've requested the check for {name}. I'll report its actual result."),
                };
            }
            if outcome=="Queued the requested follow-up after the current job. No second writer started."{
                return format!("I've queued this for {name} after its current work finishes.");
            }
    }
    if let ForegroundAck::Register{workspace,name}=effect{
        if outcome==format!("Registered existing project {workspace}. No project files changed and no work started."){
            return format!("I've added {name} to your workspaces. Nothing in the project changed.");
        }
    }
    if let ForegroundAck::Verify{name,..}=effect{
        for kind in ["temporary confined check","saved check"]{
            if outcome==format!("Dispatched Verify to {name} ({kind})"){
                return format!("I've requested a {kind} for {name}. I'll report its actual result.");
            }
        }
    }
    // Unknown, partial or blocked outcomes retain their full exact native
    // wording. Never convert a refusal, partial success or pending dispatch
    // into a claim of implementation, verification or completion.
    outcome.to_owned()
}

impl Transcript {
    /// Fold one agent event into the transcript.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::TurnStarted { prompt, turn_id } => {self.last_prompt_turn=Some(*turn_id);self.rows.push(Row::Prompt(prompt.clone()));},
            Event::DeskReaction{turn_id,emoji}=>{if self.last_prompt_turn==Some(*turn_id)&&protocol::desk::reaction_emoji(&serde_json::json!({"emoji":emoji})).is_some(){self.rows.push(Row::DeskReaction(emoji.clone()));self.last_prompt_turn=None;}},

            Event::AssistantDelta { text, .. } => match self.rows.last_mut() {
                // Keep streaming one assistant message in a single row.
                Some(Row::Assistant(current)) => current.push_str(text),
                _ => self.rows.push(Row::Assistant(text.clone())),
            },

            Event::ReasoningDelta { text, .. } => match self.rows.last_mut() {
                Some(Row::Reasoning(current)) => current.push_str(text),
                _ => self.rows.push(Row::Reasoning(text.clone())),
            },

            Event::ToolCall { name, input, .. } => {
                if matches!(name.as_str(), "propose_direction_update" | "propose_workspace_dispatch" | "propose_workspace_create" | "create_workspace" | "dispatch_workspace" | "work_on_project" | "plan_project" | "verify_workspace" | "stop_workspace" | "append_milestone" | "accept_roadmap" | "accept_task" | "accept_advance" | "answer_decision" | "react" | "source_workspace" | "workspace_status" | "inspect_workspace" | "workspace_history" | "investigate_workspace" | "find_project" | "register_workspace" | "revise_direction") { return; }
                self.rows.push(Row::ToolCall { name: name.clone(), input: input.clone() });
            }

            Event::ToolResult { name, output, .. } => {
                if matches!(name.as_str(), "propose_direction_update" | "propose_workspace_dispatch" | "propose_workspace_create" | "create_workspace" | "dispatch_workspace" | "work_on_project" | "plan_project" | "verify_workspace" | "stop_workspace" | "append_milestone" | "accept_roadmap" | "accept_task" | "accept_advance" | "answer_decision" | "react" | "source_workspace" | "workspace_status" | "inspect_workspace" | "workspace_history" | "investigate_workspace" | "find_project" | "register_workspace" | "revise_direction") { return; }
                self.rows.push(Row::ToolResult { name: name.clone(), output: output.clone() });
            }

            // The old-vs-new change of one replaced file gets its own review row, in the
            // turn it belongs to, so the pane shows the diff where the write happened.
            Event::FileDiff { path, diff, .. } => self.rows.push(Row::Diff {
                path: path.clone(),
                diff: diff.clone(),
            }),

            // A destructive call waits on the operator's Allow/Deny card, which carries
            // the call id the answer is paired with.
            Event::ApprovalRequest { turn_id, call_id, name, input, .. } => self.rows.push(Row::Approval {
                turn_id: *turn_id,
                call_id: call_id.clone(),
                name: name.clone(),
                input: input.clone(),
                decision: None,
            }),

            // The proposal gets its own Accept/Decline card, pending until answered.
            Event::Proposal { turn_id, title, description, .. } => self.rows.push(Row::Proposal {
                turn_id: *turn_id,
                title: title.clone(),
                description: description.clone(),
                decision: None,
            }),

            Event::PlanningResult{turn_id,result}=>self.rows.push(Row::Planning{turn_id:*turn_id,result:result.clone(),decision:None}),
            Event::MilestoneAdvanced{..}=>self.rows.push(Row::DeskOutcome("Saved verification passed; milestone advanced.".into())),
            Event::DeskSavedCheckShown{turn_id,proposal_id} if self.last_prompt_turn==Some(*turn_id)=>{
                let text=self.saved_check_errors.get(proposal_id).map(|error|format!("The saved check failed: {error}"))
                    .unwrap_or_else(||"The saved-check error is no longer available in this conversation.".into());
                self.rows.push(Row::DeskAcknowledgment(text));
                self.last_prompt_turn=None;
            },
            Event::DeskSavedCheckShown{..}=>{},
            Event::DeskJobOutcome { proposal_id,message,artifacts,saved_check_error,.. } => {
                if let Some(error)=saved_check_error.as_ref().filter(|error|!error.trim().is_empty()){
                    self.saved_check_errors.insert(proposal_id.clone(),error.clone());
                }
                // A native recorded verified commit is a stronger fact than
                // any assistant wording. Keep the full original notice in
                // details; only exact typed effects get a compact headline.
                let headline=artifacts.as_ref().and_then(|a|match self.direct_effects.get(proposal_id){
                    Some(ForegroundAck::Create{workspace,name,objective:true}) if workspace==&a.workspace=>Some(format!("Built {name}. Local check passed.")),
                    Some(ForegroundAck::Dispatch{action:protocol::desk::DispatchAction::Complete,workspace,name,followup}) if workspace==&a.workspace=>Some(if *followup{format!("Finished the follow-up for {name}. Local check passed.")}else{format!("Updated {name}. Local check passed.")}),
                    _=>None,
                });
                self.rows.push(Row::DeskJobOutcome{proposal_id:proposal_id.clone(),text:message.clone(),headline,artifacts:artifacts.clone()});
            },
            Event::DeskTrustedCheckDecision{outcome,..}=>self.rows.push(Row::DeskOutcome(outcome.clone())),
            Event::DeskProjectLookup{receipt,..}=>{
                // These path labels are rendered locally from the exact
                // persisted native result, never copied into provider context.
                let count=receipt.lookup.candidates.len();
                let coverage=if receipt.lookup.truncated{" Search was incomplete."}else{""};
                let headline=if receipt.lookup.by_description{match count{
                    0=>"No project folders matched those clues in the locations checked.".into(),
                    1=>"Found one possible project folder.".into(),
                    _=>format!("Found {count} possible project folders.")
                }}else{match count{0=>"No matching project folders found in the checked locations.".into(),1=>"Found one matching project folder.".into(),_=>format!("Found {count} matching project folders.")}};
                self.rows.push(Row::DeskOutcome(format!("{headline}{coverage}")));
                for (index,candidate) in receipt.lookup.candidates.iter().enumerate(){
                    let path=std::path::Path::new(&candidate.path);
                    let relative=std::env::var_os("HOME").and_then(|home|path.strip_prefix(std::path::Path::new(&home)).ok().map(|part|format!("~/{}",part.display())));
                    let location=relative.unwrap_or_else(||candidate.path.clone());
                    let changed=if receipt.changed.contains(&receipt.candidate_id(index)){" (folder identity changed; confirm this newly found candidate before registration)"}else{""};
                    self.rows.push(Row::DeskOutcome(format!("{}. {location}{changed}",index+1)));
                }
            }
            Event::DeskEffectRequested{proposal_id,effect,..}=>{
                let dispatch=match effect{
                    protocol::desk::ForegroundEffect::Proposal{proposal,start_objective,observed_active_job,..}=>match proposal.as_ref(){
                        protocol::desk::Proposal::Dispatch{workspace,action,..}=>ForegroundAck::Dispatch{action:*action,workspace:workspace.clone(),name:std::path::Path::new(workspace).file_name().unwrap_or_default().to_string_lossy().into_owned(),followup:observed_active_job.is_some()},
                        protocol::desk::Proposal::CreateWorkspace{workspace,..}=>ForegroundAck::Create{workspace:workspace.clone(),name:std::path::Path::new(workspace).file_name().unwrap_or_default().to_string_lossy().into_owned(),objective:start_objective.is_some()},
                        protocol::desk::Proposal::RegisterWorkspace{workspace,..}=>ForegroundAck::Register{workspace:workspace.clone(),name:std::path::Path::new(workspace).file_name().unwrap_or_default().to_string_lossy().into_owned()},
                        protocol::desk::Proposal::VerifyWorkspace{workspace,..}=>ForegroundAck::Verify{name:std::path::Path::new(workspace).file_name().unwrap_or_default().to_string_lossy().into_owned()},
                        _=>ForegroundAck::Other,
                    },
                    _=>ForegroundAck::Other,
                };
                self.direct_effects.insert(proposal_id.clone(),dispatch);
            },
            Event::DeskActionRequested { .. } | Event::DeskStopRequested{..} | Event::DeskAnswerRequested{..} | Event::DeskForegroundUser{..} | Event::DeskConversationAssessed{..} => {},
            Event::DeskProposal { proposal_id, proposal, .. } => self.rows.push(Row::DeskProposal {
                proposal_id: proposal_id.clone(), proposal: proposal.clone(), outcome: None,
            }),
            Event::DeskDecision { proposal_id, outcome,.. } => {
                let mut completed_queue=false;
                let mut found=false;
                for row in &mut self.rows {
                    if let Row::DeskProposal { proposal_id: id, outcome: result, .. } = row {
                        if id == proposal_id {found=true;completed_queue=result.as_deref()==Some(protocol::desk::QUEUED_DIRECTION)&&outcome!=protocol::desk::QUEUED_DIRECTION;*result = Some(outcome.clone());}
                    }
                }
                if let Some(effect)=self.direct_effects.get(proposal_id){
                    // The exact effect/receipt join is a presentation choice,
                    // not authorization or a substitute for terminal evidence.
                    if self.direct_receipts.get(proposal_id)!=Some(outcome){
                        self.direct_receipts.insert(proposal_id.clone(),outcome.clone());
                        self.rows.push(Row::DeskAcknowledgment(foreground_ack(effect,outcome)));
                    }
                }else if completed_queue || !found {self.rows.push(Row::DeskOutcome(outcome.clone()));}
            }

            // The saved direction gets its own row so the window shows the direction
            // every turn works under.
            Event::Direction { text, .. } => self.rows.push(Row::Direction(text.clone())),

            // The changed-files report is the window's status line, not a row.
            Event::FilesChanged { .. } => {},

            Event::TurnCompleted { turn_id } => {if self.last_prompt_turn==Some(*turn_id){self.last_prompt_turn=None;}}

            // A session switch carries nothing to show: the window clears the
            // transcript itself when it sees this event.
            Event::SessionStarted { .. } => {}

            // The provider report is the window's status pill, not a row: the transcript has
            // nothing to show for it, so the endpoint and model never enter the column.
            Event::Config { .. } => {}

            // Its own row: a failure must not fold into surrounding assistant text.
            Event::TurnFailed { error, .. } => self.rows.push(Row::Failure { error: error.clone() }),

            // Its own row too: a cancellation is not a failure.
            Event::TurnCancelled { .. } => self.rows.push(Row::Cancelled),

            // The terminal's events belong to the terminal pane, not the chat transcript:
            // the pane has none yet, so they are ignored here.
            Event::TerminalStarted
            | Event::SessionOpenFailed { .. }
            | Event::TerminalOutput { .. }
            | Event::TerminalExited { .. }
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
            | Event::PlanUpdated { .. }
            | Event::ToolStreaming { .. } | Event::TemporaryCheckDiagnosis{..} => {}
        }
    }

    /// The rows so far, oldest first.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Answer the Allow/Deny card the agent raised for `call_id`, recording `allowed` as
    /// the operator's choice.
    ///
    /// Returns whether a card was still waiting: an already-answered card, or one this
    /// transcript never showed, is left alone so the caller does not send the agent an
    /// answer twice.
    pub fn decide_approval(&mut self, call_id: &str, allowed: bool) -> bool {
        let Some(index) = self.rows.iter().position(|row| match row {
            Row::Approval { call_id: pending, decision: None, .. } => pending == call_id,
            _ => false,
        }) else {
            return false;
        };

        let Row::Approval { decision, .. } = &mut self.rows[index] else {
            return false;
        };
        *decision = Some(if allowed { Decision::Allow } else { Decision::Deny });

        true
    }

    /// Answer the Accept/Decline card for the task `title` + `description` that `turn_id`
    /// proposed, recording `accepted` as the operator's choice.
    ///
    /// Returns whether a card was still waiting, matched on the turn and the task text the
    /// card carries — the same pair the window sends the agent when it accepts.
    pub fn decide_proposal(&mut self, turn_id: u64, title: &str, description: &str, accepted: bool) -> bool {
        let Some(index) = self.rows.iter().position(|row| match row {
            Row::Proposal {
                turn_id: proposed,
                title: proposed_title,
                description: proposed_description,
                decision: None,
            } => {
                *proposed == turn_id && proposed_title == title && proposed_description == description
            }
            Row::Planning{turn_id:proposed,result,decision:None}=>*proposed==turn_id&&result.proposal_text().is_some_and(|(t,d)|t==title&&d==description),
            _ => false,
        }) else {
            return false;
        };

        let (Row::Proposal { decision, .. }|Row::Planning{decision,..}) = &mut self.rows[index] else {
            return false;
        };
        *decision = Some(if accepted { Decision::Accept } else { Decision::Decline });

        true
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
    fn duplicate_lookup_names_have_distinct_local_numbered_paths(){
        let mut transcript=Transcript::default();
        let home=std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
        let candidate=|parent:&str,inode|protocol::desk::ExistingWorkspace{path:home.join("Documents").join(parent).join("BookBox").to_string_lossy().into_owned(),device:1,inode};
        let receipt=protocol::desk::ProjectLookupReceipt{id:"lookup-1".into(),lookup:protocol::desk::ProjectLookup{candidates:vec![candidate("Personal",1),candidate("Work",2)],truncated:false,checked_roots:vec!["Documents".into()],max_depth:6,by_description:false},changed:vec!["lookup-1:2".into()]};
        let mut described=receipt.clone();
        described.lookup.by_description=true;
        described.lookup.truncated=true;
        transcript.apply(&Event::DeskProjectLookup{turn_id:1,receipt});
        assert!(matches!(&transcript.rows()[0],Row::DeskOutcome(text)if text.contains("Found 2")));
        assert!(matches!(&transcript.rows()[1],Row::DeskOutcome(text)if text=="1. ~/Documents/Personal/BookBox"));
        assert!(matches!(&transcript.rows()[2],Row::DeskOutcome(text)if text.starts_with("2. ~/Documents/Work/BookBox")&&text.contains("identity changed")));
        transcript.apply(&Event::DeskProjectLookup{turn_id:2,receipt:described});
        assert!(matches!(&transcript.rows()[3],Row::DeskOutcome(text)if text=="Found 2 possible project folders. Search was incomplete."));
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
    fn the_provider_report_never_becomes_a_row() {
        let mut transcript = Transcript::default();

        transcript.apply(&Event::Config {
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            model: "strata-local".to_string(),
        });
        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "hello".to_string() });

        // The endpoint and model belong to the status pill, so the column holds only the prompt.
        assert_eq!(transcript.rows(), [Row::Prompt("hello".to_string())]);
    }

    #[test]
    fn a_replaced_file_gets_its_own_review_row() {
        let diff =
            "--- a/verification-input.txt\n+++ b/verification-input.txt\n@@ -1 +1 @@\n-old\n+new\n".to_string();

        let mut transcript = Transcript::default();

        transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "update the fixture".to_string() });
        transcript.apply(&Event::ToolResult {
            turn_id: 1,
            call_id: "call_write_1".to_string(),
            name: "write".to_string(),
            output: "wrote 24 bytes".to_string(),
        });
        transcript.apply(&Event::FileDiff {
            turn_id: 1,
            path: "verification-input.txt".to_string(),
            diff: diff.clone(),
        });

        // The diff follows the write it describes, as its own review row.
        assert_eq!(transcript.rows()[2], Row::Diff { path: "verification-input.txt".to_string(), diff });
        assert_eq!(transcript.rows().len(), 3);
    }
}

#[cfg(test)]
mod desk_ack_tests{
    use super::*;
    use protocol::desk::{ForegroundEffect,Proposal,DispatchAction};
    fn dispatch(id:&str,action:DispatchAction)->Event{
        Event::DeskEffectRequested{turn_id:1,proposal_id:id.into(),invocation_id:"native-invocation".into(),deadline_ms:0,effect:ForegroundEffect::Proposal{proposal:Box::new(Proposal::Dispatch{workspace:"/fixture/Tetris".into(),action,prompt:None,expected_direction:None,expected_revision:None}),editable_paths:vec![],start_objective:None,bounded_outcome:true,continuation:None,observed_active_job:None}}
    }
    fn receipt(id:&str,text:&str)->Event{Event::DeskDecision{proposal_id:id.into(),outcome:text.into(),admitted_workspace:None}}
    #[test]
    fn desk_evidence_protocol_is_not_a_conversation_row(){
        let mut t=Transcript::default();
        t.apply(&Event::TurnStarted{turn_id:1,prompt:"Where do I open it?".into()});
        for name in ["source_workspace","workspace_status","inspect_workspace","workspace_history","investigate_workspace","find_project","register_workspace","revise_direction"]{
            t.apply(&Event::ToolCall{turn_id:1,call_id:name.into(),name:name.into(),input:"{}".into()});
            t.apply(&Event::ToolResult{turn_id:1,call_id:name.into(),name:name.into(),output:"native evidence".into()});
        }
        t.apply(&Event::AssistantDelta{turn_id:1,text:"Open the file in your browser.".into()});
        assert_eq!(t.rows().len(),2);
        assert!(matches!(&t.rows()[1],Row::Assistant(text)if text=="Open the file in your browser."));
    }
    #[test]
    fn direct_ack_is_conversational_once_but_later_terminal_is_separate(){
        let mut t=Transcript::default();
        t.apply(&Event::TurnStarted{turn_id:1,prompt:"Make it".into()});
        t.apply(&dispatch("work",DispatchAction::Complete));
        let accepted=receipt("work",&format!("Dispatched {} to Tetris",DispatchAction::Complete.label()));
        t.apply(&accepted);t.apply(&accepted);
        assert_eq!(t.rows().len(),2);
        assert!(matches!(&t.rows()[1],Row::DeskAcknowledgment(text)if text.contains("handed the work to Tetris")&&!text.contains("completed")));
        t.apply(&Event::AssistantDelta{turn_id:1,text:"Other topic".into()});
        assert!(matches!(&t.rows()[2],Row::Assistant(text)if text=="Other topic"));
        t.apply(&Event::DeskJobOutcome{proposal_id:"work".into(),message:"Actual verification failed".into(),model_receipt:"failed".into(),artifacts:None,saved_check_error:None});
        assert!(matches!(&t.rows()[3],Row::DeskJobOutcome{text,..}if text=="Actual verification failed"));
    }
    #[test]
    fn create_and_actual_dispatch_ack_is_conversational_but_partial_stays_exact(){
        let mut t=Transcript::default();
        let create=|id:&str|Event::DeskEffectRequested{turn_id:1,proposal_id:id.into(),invocation_id:"native".into(),deadline_ms:0,effect:ForegroundEffect::Proposal{proposal:Box::new(Proposal::CreateWorkspace{workspace:"/fixture/OrbitGame".into(),direction:"A game".into(),start_build:false}),editable_paths:vec![],start_objective:Some("Build a game".into()),bounded_outcome:true,continuation:None,observed_active_job:None}};
        t.apply(&create("one"));
        t.apply(&receipt("one","Created and registered /fixture/OrbitGame. Dispatched Complete project to OrbitGame"));
        assert!(matches!(&t.rows()[0],Row::DeskAcknowledgment(text)if text.contains("created OrbitGame and started building it")&&!text.contains("/fixture")));
        t.apply(&create("two"));
        t.apply(&receipt("two","Created and registered /fixture/OrbitGame. Worker unavailable"));
        assert!(matches!(&t.rows()[1],Row::DeskAcknowledgment(text)if text.contains("Worker unavailable")&&!text.contains("started building it")));
    }
    #[test]
    fn reopened_saved_check_reference_renders_exact_local_diagnostic_for_its_turn() {
        let mut t=Transcript::default();
        let events=[
            Event::DeskJobOutcome{proposal_id:"exact".into(),message:"Saved check failed earlier.".into(),model_receipt:"Failure observed.".into(),artifacts:None,saved_check_error:Some("exit status 65: missing settlement sample".into())},
            Event::DeskJobOutcome{proposal_id:"other".into(),message:"Unrelated result.".into(),model_receipt:"Observed.".into(),artifacts:None,saved_check_error:None},
            Event::TurnStarted{turn_id:7,prompt:"What blocked it?".into()},
            Event::DeskSavedCheckShown{turn_id:6,proposal_id:"exact".into()},
            Event::DeskSavedCheckShown{turn_id:7,proposal_id:"exact".into()},
        ];
        for event in events {
            t.apply(&serde_json::from_str::<Event>(&event.to_line().unwrap()).unwrap());
        }
        assert_eq!(t.rows().len(),4);
        assert!(matches!(&t.rows()[3],Row::DeskAcknowledgment(text)if text=="The saved check failed: exit status 65: missing settlement sample"));
    }
    #[test]
    fn only_typed_foreground_receipts_get_ack_and_blocker_stays_exact(){
        let mut t=Transcript::default();
        t.apply(&receipt("reviewed","Dispatched Complete project to Tetris"));
        assert!(matches!(&t.rows()[0],Row::DeskOutcome(_)));
        t.apply(&dispatch("busy",DispatchAction::Complete));
        t.apply(&receipt("busy","Queued the requested follow-up after the current job. No second writer started."));
        assert!(matches!(&t.rows()[1],Row::DeskAcknowledgment(text)if text.contains("queued this")));
        t.apply(&dispatch("plan",DispatchAction::Build));
        t.apply(&receipt("plan",&format!("Dispatched {} to Tetris",DispatchAction::Build.label())));
        assert!(matches!(&t.rows()[2],Row::DeskAcknowledgment(text)if text.contains("look into this")));
        t.apply(&dispatch("blocked",DispatchAction::Verify));
        t.apply(&receipt("blocked","Not dispatched: worker unavailable"));
        assert!(matches!(&t.rows()[3],Row::DeskAcknowledgment(text)if text=="Not dispatched: worker unavailable"));
    }
}
