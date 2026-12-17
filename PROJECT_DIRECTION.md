# Project Direction

## Goal
Build a timeless, native macOS coding workbench around Structured Intent, Ground Truth, and Human Forks.

## Verify Command
cargo test --workspace && cargo build --release

## Milestones

### Milestone 1 (CURRENT): Milestones & Scope Enforcement
Exit criteria: Empty repos get a clean roadmap on first Build; active repos stay locked to the current milestone; unit tests cover milestone parsing and prompt injection.

### Milestone 2 (UPCOMING): Harness-Enforced Verification Gate
Exit criteria: Failing verification blocks auto-commit and triggers self-fix; passing verification auto-commits cleanly with tests covering both paths.

### Milestone 3 (UPCOMING): Optional Director vs. Builder Model Routing
Exit criteria: Settings persists both model slots, agent-core routes discovery vs. execution cleanly, and tests cover single-model fallback.

### Milestone 4 (UPCOMING): Concurrent Background Workspaces & Activity Indicators
Exit criteria: Starting a turn in one workspace, switching to another, and switching back keeps the first workspace running uninterrupted with accurate sidebar indicators; cargo test --workspace and cargo build --release pass with zero warnings.