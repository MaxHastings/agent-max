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

### Milestone 8 (CURRENT): Preset-Based Director Model & Vague-Goal Bootstrap
- Let Settings choose any saved Preset (its own `base_url`, `model`, and `api_key`) for the optional Director role, defaulting to the Builder provider when unset.
- When `PROJECT_DIRECTION.md` is empty or just a vague one-line goal, have first `Build` ask 1–2 concise Decision Cards for the one-way-door forks and write the approved Goal, `## Verify Command`, and ordered `## Milestones` cleanly.
- Exit criteria: Cross-provider Director/Builder works via saved Presets, and a 1-line repo goal bootstraps into a grounded roadmap + Verify Command in one flow, verified by unit and smoke tests.

### Milestone 9 (UPCOMING): Desk — Cross-Workspace Advisor
- Pin Desk above Workspaces with a persistent advisory conversation, default Director Preset, and read-only live workspace status awareness.
- Direction and dispatch proposals must be explicitly approved; Rust writes the exact approved Direction or routes a Build, Maintain, or task request to the selected background worker. No agent-to-agent loop.
- Exit criteria: Real WKWebView smoke verifies the calm Desk UI, provider routing, exact approved write and dispatch, and persistence without unapproved changes.
