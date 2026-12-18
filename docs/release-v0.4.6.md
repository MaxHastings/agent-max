# Agent Max v0.4.6

A direct request to make or fix a project is now an execution goal, not a request to choose an internal workflow mode.

- Desk has one foreground work capability for ordinary implementation. Brainstorming, status and explicitly requested read-only planning remain separate.
- Bounded requests use the existing scoped task executor directly. No compulsory roadmap or separate verification-planning phase; the worker can inspect, implement and propose a task-local confined check when a saved check does not exist. The host verifies exact source and commits attributable files only after a passing check. A failed check cannot be replaced after its first attempt; a confined scratch path can be added without replacing the exact check.
- Explicit whole-roadmap requests still use the existing milestone workflow. Bounded fixes do not advance unrelated milestones. The original requested outcome and constraints remain available to the worker.
- A new request while an objective is active can be durably queued to follow its exact completed predecessor. The host will not start a second writer or silently rebase after source changes; Stop also cancels queued requests.
- Existing scoped execution, dirty-file ownership, isolated shell outputs and recovery safeguards remain. A task-local check does not silently become a standing Verify command or grant external account access. Legacy verification settings not pinned by the authoritative Direction cannot grant scoped worker authority.

- Mutating creation/work calls cite the actual current human message. This is provenance and a model judgment aid, not a mathematical proof of natural-language consent.
- A provider response with no visible answer or structured action gets one normal protocol retry. Hidden reasoning never executes as a tool. After read-only or denied tool use, recovery is text-only and cannot authorize new mutation.

Current status distinguishes an unverified dirty correction from an earlier passing commit, and the durable outcome reports the actual failed check.

The release rehearsal replayed the original six-turn novice conversation, a fresh independently written conversation and the earlier visual-reset regression with the same local Qwen model and separate browser checks. These are practical scenario results, not universal correctness guarantees. The name-generator implementation passed ordinary and finite collision checks; pathological repeated RNG output remains a limitation of the generated artifact. A separate cloned failed-history replay correctly reported pending, unverified changes without claiming a commit. The reusable synthetic release gate is documented in [Desk release gate](desk-release-gate.md).

A model-generated check is evidence of the tested behavior, not independent proof that every product requirement is satisfied. An actual browser acceptance check is used separately in the real-model release rehearsal. If a confined task-local check fails, the source must meet that check; invalid check or unresolved ownership pauses safely rather than manufacturing a verified commit.

Download the signed Apple Silicon macOS package; replace the existing app in Applications. Existing workspace settings and conversations stay in place.
