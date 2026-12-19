# Desk release lifecycle audit

A novice conversation A/B is the **last**, not the first, line of defense. Use
the following order for every release:

1. **Design and code contract.** Trace actual human turn → capability and
   authority → exact native dispatch → worker → verification/ownership →
   durable terminal receipt → later status or continuation. One owner per
   transition; delete obsolete or contradictory paths. Identify what is
   deterministic Rust evidence versus model judgment. Review authority and
   state changes without relying on prompt examples or model narration.
2. **Independent code audit and deterministic integration.** A second reviewer
   traces all applicable rows below, including alternate entry points and
   failure/crash intervals, and checks actual files, commands, revisions,
   event journals and UI output. Reproduce discovered contradictions in
   synthetic native or subprocess fixtures. Run the existing tests, add a
   regression at the responsible boundary, then run the exact packaged native
   app. Do not mark a row covered merely because a function name resembles it.
3. **Packaged real-model release gate.** Only after the above, run the
   [independent Desk workflow gate](desk-release-gate.md) with actual unchanged
   provider settings, frozen scenarios and unseen chaotic novice turns.
   Periodically compare the same model, tasks and initial state against
   OpenCode. Inspect objective behavior with an independent browser/CLI
   checker; don't tune the product to scenario words or treat tests written by
   the implementation model as independent acceptance proof.

## Lifecycle invariant matrix

Source links identify current deterministic coverage, not a claim that every
possible interleaving or model output has been tested. Audit the corresponding
Rust and native entry points for changes every release.

| Transition / boundary | Invariant to check | Existing evidence |
| --- | --- | --- |
| Chat, source, standing review → foreground authority | Greetings or unrelated conversation do not initiate stale project research; only current scoped evidence requests allow reads, and status/read-only holds/source instructions do not authorize mutations; one structured primary decision answers ordinary chat or chooses exact operations; same-thread active admitted goal and queued successor available without invented design; only actual marked human dialogue, supported exact effect, active invocation and native identity can reach host. A genuine inspect-and-fix can continue after source. Narrowing cannot widen scope. Turn-only non-authorization is not a global durable freeze. Explicit persistent holds can be superseded only for the exact admitted workspace and older source turns; newer and sibling restrictions survive restart. The next action still requires new current authorization. | [Desk subprocess tests](../crates/agent-core/tests/desk.rs): source_read_and_background_turn_cannot_open_foreground_effects, foreground_inspection_can_lead_to_exact_judged_work_without_source_authority, durable_thread_hold_requires_exact_current_lift_even_if_later_assessment_omits_it, scoped_supersession_replays_only_exact_admitted_mutation_and_preserves_new_restrictions, native --supersession, narrower_retry_cannot_remove_exact_path_scope_or_call_second_judge, revoking_a_standing_grant_stops_the_next_worker_action, legacy_long_project_thread_cannot_hijack_current_conversation_with_research, current_read_scope_allows_requested_source_once_without_exposing_sibling, scoped_status_returns_only_requested_workspace_summary. |
| Action admission → actual receipt | Supported action only; exact scope/target, current invocation and basis; malformed arguments may be corrected, duplicates cannot dispatch twice. Hidden/empty responses never execute. The single primary uses strict visible JSON reply/reaction/operations on every round, not separate speech and selection or optional provider tools. Native operations still pass exact scope/identity gates and independent effect judgment. Act without structured effect and Inspect without actual evidence cannot publish speculative prose; one repair then actual no-effect report. Same-round partial receipt includes refused targets. Receipt after actual host result, not model promises. Exact linked decisions single use, retry only when definitive no effect and same basis; malformed journal fails closed. | [Desk tests](../crates/agent-core/tests/desk.rs): foreground_capability_is_bound_to_native_invocation_and_actual_receipt, invalid_foreground_arguments_can_be_corrected_but_dispatched_effect_cannot_duplicate, hidden_reasoning_is_never_executed_and_empty_response_retries_once, actual_multi_effect_receipts_end_round_and_speculative_prose_is_never_shown, action_without_tool_cannot_publish_fabricated_success_and_repairs_once, read_only_disposition_requires_actual_evidence_before_summary, mixed_accepted_and_denied_effect_round_displays_actual_partial_receipt; [native lifecycle tests](../crates/gui/src/desk_lifecycle.rs): linked_task_retry_requires_no_durable_objective_or_worker_run. |
| New or existing project → bounded implementation | New Documents child created exclusively, no overwrite or invented stack. Normal requested outcome starts a bounded task, not roadmap; review/plan stays read-only. Existing satisfied code gets an actual check without busywork or forced commit. | Native `--bounded-work`, `--legacy`, `--legacy-workspace`, default; [research subprocess](../crates/agent-core/tests/research.rs): already_satisfied_bounded_outcome_must_verify_without_forcing_a_commit; post_read_plan_is_independently_judged_and_review_does_not_bootstrap. |
| Clean/dirty worktree, edit scope → owned outputs | Exact file or explicit subtree; no prefix-sibling, symlink/alias, protected Direction or unauthorized exports. Pre-existing unrelated dirty/staged/sentinel files remain untouched. Shell stage disposable, declared outputs only, no silent import of transient artifacts or old dirty bytes. | [Task ownership and isolation tests](../crates/agent-core/src/git/task.rs), [research subprocess](../crates/agent-core/tests/research.rs): direct_isolated_task_cannot_import_shell_or_typed_writes_outside_named_paths, explicit_directory_scope_allows_children_but_not_prefix_sibling_or_private_paths; native `--objective-scope`, `--objective-scaffold`. |
| Missing/saved Verify → exact check evidence | Task-local confined check can be supplied without new standing authority; check-only evidence is tied to exact tested inputs. New broader trusted check requires actual native control. Scratch rejected before execution does not pin invalid scope; attempted predicate cannot be replaced with a weaker check; identical failed basis pauses. | [research tests](../crates/agent-core/tests/research.rs): direct_outcome_can_verify_new_work_without_saved_project_check, failed_task_local_check_cannot_be_replaced_to_manufacture_commit, rejected_initial_scratch_can_correct_same_predicate_without_pinning_invalid_scope, rejected_scratch_addition_preserves_previously_admitted_check_scope; [verification tests](../crates/agent-core/tests/verification.rs); native `--objective-no-verify`, `--objective-repeat`, `--objective-trusted-check`, `--objective-trusted-decline`. |
| Check → commit / no commit | A test pass is not a commit or full semantic correctness. Exact owned bytes only and exact verified basis; failure/unknown is never green. Auto-commit disabled retains verified-uncommitted checkpoint, bounded outcome may complete without a commit, whole roadmap pauses. | [research tests](../crates/agent-core/tests/research.rs): auto_commit_disabled_preserves_exact_verified_owned_edits_across_new_task, already_satisfied_bounded_outcome_must_verify_without_forcing_a_commit; native `--objective-recovery`, `--objective-existing`, `--bounded-work`; [verification tests](../crates/agent-core/tests/verification.rs). |
| Running → correction / Stop / navigation | One writer, queued correction bound to observed active job then exact confirmed predecessor final basis, never transient dirty hash or external silent rebase. Stop requested is distinct from actual worker cancellation; late commit can win finalization. No next step after requested Stop. Workspace conversation navigation does not cancel work. | Native `--bounded-queue`, `--bounded-resume`, `--objective-stop`; [workflow](../crates/gui/src/workflow.rs), [native tests](../crates/gui/src/main.rs): workspace_navigation_does_not_pause_or_replace_active_work; desk exact_stop_keeps_mixed_brainstorm_text_only_and_does_not_wait_for_intent_judge. |
| Partial edits / failed check / crash → reopen and continue | Sole exact manifest/session/authority, current hashes and scope; previous attempted check pinned; stale or unknown files cannot be adopted. Under workspace lease reconcile dead exact linked run from strict recorded terminal or interrupted, no fictitious success. Review attaches to sole workspace checkpoint, not open conversation. | [recovery protocol](../crates/protocol/src/recovery.rs), [linked action journal](../crates/protocol/src/action_history.rs), [research tests](../crates/agent-core/tests/research.rs): retained_foreground_task_can_amend_after_restart_but_cannot_replace_check_or_adopt_dirt, interrupted_precheck_draft_is_verified_even_without_new_edits_in_new_session; native `--bounded-resume`, `--objective-restart`, `--objective-recovery`. |
| Plan/advance → persisted Direction | Existing legacy prose preserved; exact typed canonical plan and saved command; current passing revision before authorized advancement, CAS interruption reconciles actual persisted state. Direction change cannot invalidate retained or active task. | [milestone codec](../crates/protocol/src/milestones.rs), [verification tests](../crates/agent-core/tests/verification.rs): host_only_verification_advances_only_exact_passing_revision_without_model_or_commit, cancelling_host_only_verification_cannot_advance; native `--legacy`, `--legacy-reverify`, `--legacy-workspace`. |
| Terminal → status/restart | Exact originating Desk receipt once, latest actual run + current dirty/verification state (not older green commit or filtered catalog as truth); incomplete/malformed evidence explicit unknown. Active linked job/choice cannot be orphaned by deleting its Desk thread. | [Desk tests](../crates/agent-core/tests/desk.rs): reopened_status_distinguishes_failed_pending_work_from_old_verified_commit; [research tests](../crates/agent-core/tests/research.rs): nested_research_distinguishes_git_filename_metadata_dirty_truth_and_filtered_content; native default, `--objective-restart`, `--bounded-resume`. |

## Run the deterministic release floor

Use a clean authorized checkout, Rust toolchain and macOS. Serialize heavy
build/test work so process timeouts measure actual behavior rather than
competing compilation. Then build the signed package and uniquely identified
nonactivating QA copy; independently compare executable content and signatures.

    cargo test --workspace -- --test-threads=1
    cargo clippy --workspace --all-targets -- -D warnings

Native smoke runs one at a time with fresh isolated synthetic homes and
unique evidence directories, no real model or production app:

    export AGENT_MAX_QA_BACKGROUND=1
    for mode in conversation-readback terminal-evidence supersession long-history bounded-work bounded-queue bounded-resume objective objective-restart objective-scope objective-stop objective-repeat objective-existing objective-scaffold objective-no-verify objective-trusted-check objective-trusted-decline objective-recovery legacy-reverify legacy-workspace legacy; do
      python3 scripts/smoke-desk-core.py --bundle "$QA_BUNDLE" --evidence-dir "$SCRATCH/$mode" --"$mode" || exit 1
    done
    python3 scripts/smoke-desk-core.py --bundle "$QA_BUNDLE" --evidence-dir "$SCRATCH/default"

Review actual gate reports and terminal/verification/commit artifacts, not only
process exit. A failure holds release until understood. Re-run materially
changed paths after fixes, then exact artifact/signature equivalence. Retain
small synthetic evidence and hashes; no production state, credentials, raw
private conversation, or orphaned build trees.

## Known limits to retest honestly

- Semantic checks use the selected model independently; they are not proof of
  natural-language intent. Conversational Stop uses exact native active identity, current primary scope and independent effect judgment; native Stop remains immediate. A model can still misclassify a natural-language reply; actual admitted/queued/applied/verified facts only come from host receipts. Mixed explicitly requested factual reads after effect use actual scoped evidence and text-only summary, or report missing evidence.
- Model-created task checks may miss requirements: a pass establishes the
  tested predicate, not all possible behavior. Use externally defined CLI or
  browser acceptance in real rehearsals. Ordinary clean no-op completion
  still requires successful source observation and actual passing check.
- Whole-roadmap automation pauses when verified changes intentionally remain
  uncommitted; no silent commit. Legacy interrupted checkpoints with unknown
  ownership/check history require review, not automatic adoption.
- Next capability tranche: conversational find/register of existing projects,
  scoped Direction revision without losing existing intent or Verify,
  check-only temporary confined verification for fresh or interrupted work,
  and staged self-update through existing explicit replacement boundary.
  These are not covered by pretending the currently available tools implement
  the missing capability.

### Conversational continuity: first/second-line gates before live novice QA

A useful answer is a user-visible result, not simply a successful protocol turn.
An unexplained action, including an unsolicited read-only researcher or planner,
is a release failure even if no source changed. A useful visible reply or exact
native acknowledgment must appear in the originating conversation; a completed
protocol turn or hidden technical receipt is insufficient. Audit every current
conversation disposition against its actual effects. Existing
project facts and work-in-progress are reads; requesting a new strategic plan is
a distinct read-only job, not a replacement for explaining the current plan.

| Invariant | Deterministic coverage | Packaged/live acceptance |
|---|---|---|
| Discuss: greeting, reaction, unrelated topic, complaint | `legacy_long_project_thread_cannot_hijack_current_conversation_with_research`; one tool-free primary decision | Immediate natural reply unrelated to active project unless asked; no unsolicited research/choices. |
| Inspect: explain existing goal/plan/progress | `active_project_plan_question_reads_native_goal_without_dispatch_or_source_worker`; actual scoped native snapshot + strict durable objective; one provider call from actual admitted active state, no executed operations, no unrelated source/goal | While real worker is active, ask what the plan is; meaningful short answer without waiting for or starting another worker. Unknown design stays unknown. |
| Inspect: actual source/details | `explaining_an_existing_design_never_selects_a_new_planning_job`; forced unadvertised plan rejected, actual evidence retrieved; scoped status regression; `inspected_status_does_not_cover_requested_source_or_sibling` exact scope/category coverage | Explain technology, look, controls or differences from actual evidence, no second job or state mutation. |
| Inspect: genuinely new strategic plan | `post_read_plan_is_independently_judged_and_review_does_not_bootstrap`; exact current primary planning scope and exact semantic effect judgment | Explicit new plan only; one read-only job, no implicit implementation. |
| Act: exact accepted dispatch or blocker | Existing direct request/correction, no-effect and `mixed_accepted_and_denied_effect_round_displays_actual_partial_receipt` in both orders with independently scoped sibling and preserved feasibility denial; native foreground acknowledgment row tests | Short ordinary assistant acknowledgment from the real host receipt; no model completion claims, no duplicate cards; terminal actual check/commit arrives separately. |
| Malformed/contrary model operation | Readback unexpected-tool canary; existing scope/Stop/mutation and primary protocol tests | No worker/effect on unadvertised call. One bounded same-evidence repair, truthful failure otherwise. |
| Continuity and privacy | Existing reopen/hold supersession/native receipt projection; native status selects exact scope, strict run/objective readers; deleted settled origin vs malformed existing log, append-once terminal retry tests | Ask again after reopen; show current evidence, no resurrection of stale agenda, sibling untouched; technical details only on request. |

Run the packaged deterministic `scripts/smoke-desk-core.py --conversation-readback` gate in a uniquely named isolated background QA bundle. This deliberately exercises native visible acknowledgment and two active-worker plan explanations before one actual terminal completion; it is not a live language-quality score.

The terminal-evidence gate uses two actual committed requests and recorded verified-file receipts, checks truthful transient Reading/Checking UI before actual host acknowledgment and compact closed completion details with exact relative reveal controls, then checks direct one-primary path readback, genuinely missing regular path metadata, scoped actual source inspection without protocol names in the native transcript, and no new effects. It never opens Finder during nonactivating QA; the resolver is tested against missing, unregistered, unrecorded, traversal, and symlink paths. The temporary path disappearance is confined to the synthetic fixture and restored.

Record provider calls and elapsed wall time for each actual user-facing reply,
the native effect/job count, whether reply appears before worker completion,
and actual filesystem/Git outcome. A deterministic test passing is not evidence
of conversational taste; independently held-out live phrasing and frozen real
regressions are the last line, not a substitute for code/contract review.

### Capability-extension regression matrix

| Boundary | Deterministic coverage |
|---|---|
| Scoped existing-project lookup and registration | Desk subprocess: exact lookup name, compact candidate wire before/after reopen, stale identity and replacement within a single human turn rejected, exact new human selection resolves original local receipt. Protocol/persistence tests: bounded roots, symlink/alias and inode validation, atomic registration without touching project files. |
| Explicit Direction pivot | Desk subprocess: actual current Act and exact-effect judgment, typed native pivot carrying original snapshot without source writes. Protocol tests: preserve completed milestones, protected Verify and unrelated bytes; stale CAS refuses. Native queued application uses the same exact snapshot. |
| Temporary check | Desk subprocess: actual scoped read-only verification retains no-edit hold. Worker tests: confined check against exact retained dirty revision, no code/Direction/ownership/commit changes, scratch correction, stale basis and broader permissions refused, cancellation. Native evidence tests: temporary equal-command observation cannot become a saved milestone gate or shadow ordinary saved verification. |

These capabilities passed the separate v0.4.10 release gate; see [release notes](release-v0.4.10.md) for actual observed outcomes and limitations. Earlier behavioral evidence remains scoped to its tested runtime.
