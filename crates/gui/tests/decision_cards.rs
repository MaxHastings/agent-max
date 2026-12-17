//! Decision Cards in the transcript pane: the agent's `proposal` and `approval_request`
//! events fold into their own rows, and the pane renders each as a card whose buttons carry
//! the id the window needs to answer it — the proposal's turn and task text, the tool call's
//! `call_id` — so the operator's choice reaches the agent from inside the transcript instead
//! of a modal dialog.

use gui::{markdown, transcript};
use protocol::Event;

const TITLE: &str = "Add changelog";
const DESCRIPTION: &str = "Write a CHANGELOG.md entry for the release";
const CALL_ID: &str = "call_write_1";
const WRITE_INPUT: &str = r#"{"path":"notes.txt","content":"hello from agent"}"#;

/// The transcript one proposal and one pending tool approval produce, in arrival order.
fn transcript_with_both_questions() -> transcript::Transcript {
    let mut transcript = transcript::Transcript::default();

    transcript.apply(&Event::TurnStarted { turn_id: 1, prompt: "add a changelog".to_string() });
    transcript.apply(&Event::Proposal {
        turn_id: 1,
        title: TITLE.to_string(),
        description: DESCRIPTION.to_string(),
    });
    transcript.apply(&Event::ApprovalRequest {
        turn_id: 2,
        call_id: CALL_ID.to_string(),
        name: "write".to_string(),
        input: WRITE_INPUT.to_string(),
    });

    transcript
}

#[test]
fn a_proposal_renders_an_actionable_accept_decline_card() {
    let transcript = transcript_with_both_questions();
    let document = markdown::transcript_html(transcript.rows());

    assert!(
        document.contains("<section class=\"card proposal\">"),
        "the proposal should be its own card: {document}"
    );
    assert!(
        document.contains(&format!("data-kind=\"proposal\" data-choice=\"accept\" data-turn=\"1\" data-title=\"{TITLE}\"")),
        "Accept must carry the proposal's turn and task text: {document}"
    );
    assert!(
        document.contains("data-choice=\"decline\""),
        "the card needs a Decline button beside Accept: {document}"
    );
    assert!(document.contains(TITLE) && document.contains(DESCRIPTION), "the card must show the task: {document}");
    assert!(
        document.contains("onclick=\"decide(this)\"") && document.contains("window.webkit.messageHandlers.decision"),
        "the buttons must post their choice to the window: {document}"
    );
}

#[test]
fn an_approval_request_renders_an_actionable_allow_deny_card_carrying_its_call_id() {
    let transcript = transcript_with_both_questions();
    let document = markdown::transcript_html(transcript.rows());

    assert!(
        document.contains("<section class=\"card approval\">"),
        "the approval request should be its own card: {document}"
    );
    assert!(
        document.contains(&format!("data-kind=\"approval\" data-choice=\"allow\" data-call=\"{CALL_ID}\"")),
        "Allow must carry the call id the answer is paired with: {document}"
    );
    assert!(
        document.contains(&format!("data-kind=\"approval\" data-choice=\"deny\" data-call=\"{CALL_ID}\"")),
        "Deny must carry the same call id: {document}"
    );
    assert!(document.contains("Allow the write tool?"), "the card must name the tool: {document}");
    assert!(
        document.contains("notes.txt"),
        "the card must show the arguments it is gating: {document}"
    );
}

#[test]
fn an_answered_card_shows_its_choice_and_no_buttons_left_to_press() {
    let mut transcript = transcript_with_both_questions();

    assert!(transcript.decide_proposal(1, TITLE, DESCRIPTION, true), "the pending proposal has a card to answer");
    assert!(transcript.decide_approval(CALL_ID, false), "the pending approval has a card to answer");
    assert!(!transcript.decide_approval("call_other", true), "a call this transcript never asked about has no card to answer");

    let document = markdown::transcript_html(transcript.rows());

    assert!(
        document.contains("<p class=\"card-answer\">accepted</p>"),
        "an accepted proposal should show its answer: {document}"
    );
    assert!(
        document.contains("<p class=\"card-answer\">denied</p>"),
        "a denied tool call should show its answer: {document}"
    );
    assert!(
        !document.contains("<button class=\"card-button\""),
        "an answered card must not offer buttons again: {document}"
    );

    // A second press on the same card is not a second answer.
    assert!(!transcript.decide_proposal(1, TITLE, DESCRIPTION, false), "the card is already answered");
}

#[test]
fn card_payload_text_cannot_break_out_of_its_attribute() {
    let mut transcript = transcript::Transcript::default();

    transcript.apply(&Event::Proposal {
        turn_id: 3,
        title: "\" onmouseover=\"alert(1)".to_string(),
        description: "<script>alert(1)</script>".to_string(),
    });

    let document = markdown::transcript_html(transcript.rows());

    assert!(
        !document.contains("<script>alert(1)</script>"),
        "the task text must be escaped, never markup: {document}"
    );
    assert!(
        document.contains("&quot;") && document.contains("&lt;script&gt;"),
        "quotes and markup in the payload must be escaped: {document}"
    );
}
