# Project Direction

## Goal
Build a calm, truthful, native macOS coding workbench around one file (`PROJECT_DIRECTION.md`), real Verification before commit, task-isolated Git Undo, and Decision Cards for human forks.

## Verify Command
cargo build -p agent-core && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo build --release && ./scripts/smoke-macos.py

## Milestones

### Milestone 7 (DONE): Single Source of Truth & Rock-Solid UX
- Unify Direction, Milestones, and Verify Command onto one file (`PROJECT_DIRECTION.md`, reading legacy `.pi/direction.md` only if absent) so editing or removing milestones in the Direction drawer works directly.
- Fix broken/flaky core UX at the root: `+ New thread` always works cleanly; refreshing Files/Review or pressing `⌘R` never white-screens the WebView; scrolling up during streaming never snaps back down; never show fake token counts (real usage only or quiet); bound drawers and collapse `DONE` milestones; generate readable thread titles (never leak internal prompts); align sidebar buttons.
- Lock all of these into `scripts/smoke-macos.py` so regressions are caught on the real `WKWebView` surface.
- Exit criteria: Zero broken controls, zero white screens, zero scroll-fighting, and full Verify Command passing with zero warnings.

### Milestone 8 (DONE): Preset-Based Director Model & Vague-Goal Bootstrap
- Let Settings choose any saved Preset (its own `base_url`, `model`, and `api_key`) for the optional Director role, defaulting to the Builder provider when unset.
- When `PROJECT_DIRECTION.md` is empty or just a vague one-line goal, have first `Build` ask 1–2 concise Decision Cards for the one-way-door forks and write the approved Goal, `## Verify Command`, and ordered `## Milestones` cleanly.
- Exit criteria: Cross-provider Director/Builder works via saved Presets, and a 1-line repo goal bootstraps into a grounded roadmap + Verify Command in one flow, verified by unit and smoke tests.

### Milestone 9 (DONE): Desk — Cross-Workspace Advisor
- Pin Desk above Workspaces with a persistent advisory conversation, default Director Preset, and read-only live workspace status awareness.
- Direction and dispatch proposals must be explicitly approved; Rust writes the exact approved Direction or routes a Build, Maintain, or task request to the selected background worker. No agent-to-agent loop.
- Exit criteria: Real WKWebView smoke verifies the calm Desk UI, provider routing, exact approved write and dispatch, and persistence without unapproved changes.

### Milestone 10 (DONE): Desk Evidence & Independent Review
- Record durable observations of known workspace Git state, actual direction and harness verification outcomes; offer read-only inspection without source or secret access.
- Exit criteria: an ordinary chat is not treated as a verified result, evidence changes are de-duplicated and persistent across relaunch, and independent inspection cannot mutate any workspace.

### Milestone 11 (DONE): Proactive Desk & Scoped Standing Permissions
- Opt-in local proactive review triggered by measured workspace changes and a configurable interval. Resume overdue checks on reopen, without a daemon or automatic external service.
- Standing permissions explicitly bound to a workspace and action, with task/Auto grants tied to exact direction and granted scope.
- Exit criteria: no unapproved dispatch, no repeated feedback loops, no focus theft, persisted audit receipts, and stale permissions rejected.

### Milestone 12 (DONE): Grounded Cross-Project Continuity
- Connect prior decisions and outcomes to subsequent recommendations through durable evidence.
- Exit criteria: restart, revoked permissions, historical checks and relevant findings remain traceable; unchanged work does not prompt repetitive suggestions.

### Milestone 13 (DONE): Safe Self-Improvement
- Build and verify a candidate separately, approve a deterministic update handoff, relaunch with preserved Desk/pending-work state, retain a known-good rollback.
- Exit criteria: real packaged health and restart test, successful candidate and failed startup both exercised in isolated profiles.

### Milestone 14 (DONE): Cohesive Native UX & Release
- Review packaged Desk, workspace and outcome/decision surfaces with screenshots and realistic workflows; remove avoidable friction, improve hierarchy, accessible responsive behavior and history continuity.
- Exit criteria: real WKWebView gates for regressions, package and installed entry point verified, one v0.4.0 release after all milestones.

### Milestone 15 (DONE): Conversation-first Desk workspace creation
- Create a named new Git workspace directly under Documents from an approved Desk proposal; save one Direction, register once, optionally start read-only Build, remain in Desk.
- Compact inline action summaries, exact conversational confirmation and attached non-authorizing reactions; no redundant approvals.
- Exit criteria: isolated native packaged creation/reopen, collision/traversal/symlink refusal, ambiguous approval refusal, emoji replay, all earlier native and release gates.

### Milestone 16 (DONE): Desk source-grounded collaboration
- Reproduce first-session friction: answer from actual source and recent diffs without asking permission to research; optional isolated read-only investigator reuses configured Builder, returns cited findings only. Verify actual local tag/running bundle and reconcile current runtime status with historical worker report.
- Preserve informed task control: exact explicit user dispatch, truthful conversational receipt, safe same-Verify Direction update while running, shared structured-write CAS.
- Exit criteria: first-session packaged replay, direct/independent research and privacy boundary regression, live local model replay when idle, no changes to active user checkout or deployment before review.

- Verification: integrated v0.4.1 build 8 passed 258 Cargo tests, strict Clippy, packaged WKWebView first-session + sidebar persistence, stale/restarted Direction, workspace creation and packaged updater success/rollback. Live Qwen replay on isolated test projects passed the original + independent task contract, exact verified commit and queued Direction without redundant approval. User checkout and interrupted recovery remain unchanged; publication/installation pending safe handoff.
