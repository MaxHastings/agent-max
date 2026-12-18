# Agent Max v0.4.4 (build 11)

This release replaces the fragmented milestone workflow with one typed project-planning and execution contract, and includes the conversational Desk improvements developed since v0.4.2.

- Desk routes local work through typed, scoped foreground capabilities rather than English permission parsers or recurring approval cards. Exact job receipts distinguish requested work, results, verification and commits; ordinary conversational choice answers can continue the linked decision.
- Direction, Build, Maintain, Tasks and Auto use the same validated project state and durable planning/task lifecycle. Existing human-authored Direction prose and saved Verify commands are preserved. Unstructured plans can become explicit roadmaps without overwriting prior notes; malformed canonical plans fail closed.
- Milestones advance only with a passing saved check at the exact relevant revision. If an accepted transition has stale verification, the worker runs the saved check without a model request or implementation/commit, then advances only on pass. Failure, cancellation, interrupted recovery and revision drift are distinguished.
- Native workspace and Desk share the same linked, single-use planning/result acceptance and revision checks. Selected choice details survive fresh worker context.

Verification: 252 Rust tests passed, strict Clippy passed, and 35 actual packaged native mock checks passed, including restart, legacy Direction preservation, direct Workspace acceptance, and stale-check advancement. Two final synthetic local-Qwen rehearsals exercised a verified scoped fix through milestone completion and a fresh project idea through saved roadmap with no code written. Local model replies can still require clarification or misstate status; actual host receipts and deterministic guards remain authoritative. A trusted saved Verify command is executable under the user's normal process permissions, not an OS sandbox.

macOS Apple Silicon (arm64). This release intentionally does not include the experimental language-server or English intent-validator paths.
