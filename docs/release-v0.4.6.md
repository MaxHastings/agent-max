# Agent Max v0.4.6

A direct request to make or fix a project is now an execution goal, not a request to choose an internal workflow mode.

- Desk has one foreground work capability for ordinary implementation. Brainstorming, status and explicitly requested read-only planning remain separate.
- Bounded requests use the existing scoped task executor directly. No compulsory roadmap or separate verification-planning phase; the worker can inspect, implement and propose a task-local confined check when a saved check does not exist. The host verifies exact source and commits attributable files only after a passing check. A failed check cannot be replaced after its first attempt.
- Explicit whole-roadmap requests still use the existing milestone workflow. Bounded fixes do not advance unrelated milestones. The original requested outcome and constraints remain available to the worker.
- A new request while an objective is active can be durably queued to follow its exact completed predecessor. The host will not start a second writer or silently rebase after source changes; Stop also cancels queued requests.
- Existing scoped execution, dirty-file ownership, isolated shell outputs and recovery safeguards remain. A task-local check does not silently become a standing Verify command or grant external account access. Legacy verification settings not pinned by the authoritative Direction cannot grant scoped worker authority.

A model-generated check is evidence of the tested behavior, not independent proof that every product requirement is satisfied. An actual browser acceptance check is used separately in the real-model release rehearsal. If a confined task-local check fails, the source must meet that check; invalid check or unresolved ownership pauses safely rather than manufacturing a verified commit.

Download the signed Apple Silicon macOS package; replace the existing app in Applications. Existing workspace settings and conversations stay in place.
