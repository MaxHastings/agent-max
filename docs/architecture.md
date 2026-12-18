# Architecture and operations

Agent Max is a native macOS application made of four Rust crates:

| Crate | Responsibility |
| --- | --- |
| `protocol` | Typed NDJSON messages, project Direction codec, action history, revision identities, task scope and recovery. |
| `agent-core` | OpenAI-compatible streaming client, source tools, task execution, saved verification, Git integration and terminal PTY. |
| `gui` | AppKit window with embedded WKWebView and static HTML/CSS/vanilla JavaScript; per-workspace runtime, Desk and native dialogs. |
| `updater` | Deterministic signed-bundle update handoff and startup health verification. |

No Electron or JavaScript build toolchain is required. The app runs on macOS 13+; the published package is arm64.

## Local state

`PROJECT_DIRECTION.md` is the single writable project Direction, including the canonical typed milestone section and saved Verify command. An older `.pi/direction.md` can be read only when no authoritative file exists. Human-authored prose is preserved when initializing a roadmap.

Workspace event logs and recovery checkpoints live under the project's `.pi/sessions/`. Desk history, workspace registration, settings and durable linked action records live under `~/.pi/`. Provider settings may be per-workspace or global; environment fallbacks include `AGENT_BASE_URL`, `AGENT_MODEL` and `AGENT_API_KEY`. Settings supports named Builder and Director presets, each with its own endpoint/model/key.

## Execution and trust

Read-only discovery produces typed Work, Roadmap, Choice, Advance or NoWork results. Accepted linked actions require matching source session, turn, revision and Direction. A user-started project objective can save a typed confined local check with declared disposable output paths. A check needing broader account access pauses for one native Allow this check control bound to the exact displayed command and revision. A reviewed transition runs the saved check when previous verification is stale; it advances only on an actual pass at the pinned revision.

Foreground Desk tasks use scoped typed writes and rooted file paths. Task shell tools on macOS execute in a disposable confined copy and import only attributable outputs; saved verification runs on an exact source snapshot and discards outputs. A model-planned check is confined to its declared scratch paths; explicitly trusted checks retain normal account access outside the real project. Ordinary non-task explicit shell commands retain normal account permissions. This is not a general-purpose sandbox. Use trusted workspaces and providers. Source-derived material may be sent to configured model providers; read-only investigators can return source-derived findings, and ordinary source may contain secrets. No model output alone proves a task succeeded.

Verified local auto-commit attributes direct task writes and successful confined shell imports to previously clean or exactly task-owned files. Unrelated pre-existing changes stay local. Unattributed edits need manual review; recoverable task manifests survive a blocked commit. See [Task output ownership](task-output-provenance.md). Stop cancels the exact active run, not unrelated work; interrupted edits remain for recovery. Git-visible revision checks are not proof about ignored or external files.

## Optional ongoing review

Desk can review observed workspace changes at a configured interval while the app is running. Scope and explicit standing permissions are enforced separately from model recommendations. Standing Task/Auto grants bind a concrete workspace, Direction and allowed paths; Verify-only dispatch is foreground, not a standing grant. Auto is an active loop over an agreed current milestone, not a scheduler. A user-started Desk Complete objective uses the same workspace runtime to move through an agreed roadmap, recording typed planning/implementation/recovery/advance checkpoints. It continues while the app runs, resumes only from confirmed exact terminal state on reopen, and pauses for changes, real product decisions, unresolved ownership or lack of progress. It can establish a confined local check but cannot grant itself broader account execution, or prove arbitrary semantic acceptance criteria merely from a passing command.

## Source build and test

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
./scripts/bundle-macos.sh
```

The packaging script creates a signed native app, ZIP and DMG under `target/release`; set `AGENT_MAX_PACKAGE_DIR` to another directory below this checkout's `target` for isolated packaging.

The repository includes deterministic loopback fixture tests and packaged WKWebView smoke tests. For example, run:

```sh
python3 scripts/smoke-desk-core.py \
  --bundle "target/release/Agent Max.app" \
  --legacy-reverify --evidence-dir target/qa-reverify
```

Use an isolated QA bundle/profile and avoid overlapping live user sessions. See [workflow-core.md](workflow-core.md) for project state and verification details. Release notes specify which actual packaged and real-model rehearsals were completed.

## Self-update

Desk can prepare a candidate from an Agent Max source workspace. Installation is separately authorized. The updater waits for old workers and app to exit, validates bundle identity, swaps the app and verifies startup, preserving the handoff and restoring its known-good bundle on startup failure. This is a local update workflow, distinct from downloading a public release in Finder.
