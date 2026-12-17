# Project Direction

## Goal
Build a timeless, native macOS coding workbench around Structured Intent, Ground Truth, and Human Forks.

## Verify Command
cargo build -p agent-core && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo build --release && ./scripts/smoke-macos.py

## Milestones

### Milestone 1 (DONE): Milestones & Scope Enforcement
Exit criteria: Empty repos get a clean roadmap on first Build; active repos stay locked to the current milestone; unit tests cover milestone parsing and prompt injection.

### Milestone 2 (DONE): Harness-Enforced Verification Gate
Exit criteria: Failing verification blocks auto-commit and triggers self-fix; passing verification auto-commits cleanly with tests covering both paths. Long threads compact older tool output and recover from provider context overflows without repeating tool actions.

### Milestone 3 (DONE): Concurrent Background Workspaces & Activity Indicators
Exit criteria: Starting a turn in one workspace, switching to another, and switching back keeps the first workspace running uninterrupted with accurate sidebar indicators and silent macOS notifications when attention is elsewhere; cargo test --workspace and cargo build --release pass with zero warnings.

### Milestone 4 (DONE): Optional Director vs. Builder Model Routing
Exit criteria: Settings persists both model slots, agent-core routes discovery vs. execution cleanly, and tests cover single-model fallback.

### Milestone 5 (DONE): Daily-driver polish
Exit criteria: Interactive terminal, drafts, shortcuts, search, branch and context indicators, file links and highlighting work in the bundled app. Threads support filtering and persistent inline names. Refocusing refreshes Review and the open file tree and contents.

### Milestone 6 (DONE): Reliable task execution and recovery
Exit criteria: Automatic commits isolate observed writes, Undo checks the recorded tip, and Auto pauses when progress stops. Roadmap updates require a current human decision. Interrupted tasks can resume through read-only inspection. Context limits and provider usage inform lightweight trimming. Unbundled launches keep notification indicators without invoking the notification center.
