<p align="center">
  <img src="assets/icon.png" alt="Agent Max" width="128" />
</p>

# Agent Max

A fast, lightweight, native macOS Codex-style desktop coding agent built in Rust (`~12 MB` `.app` bundle — zero Electron, zero Node.js, zero Chromium).

Works out of the box with **local OpenAI-compatible servers** (Strata, llama.cpp, Ollama, LM Studio, vLLM) as well as **hosted providers** (OpenAI, OpenRouter, etc.).

## Why Agent Max?

Most coding-agent UIs either bury you in raw terminal logs or run off silently making 3,000 lines of assumptions you regret later. Agent Max is built around a **direction-driven workflow**:

- **Desk (⌘0)** — A calm, ongoing conversation for brainstorming, screenshot critique, project priorities and cross-workspace handoffs. Desk can inspect observed Git/verification evidence and dispatch a direct read-only review without asking twice.
- **Project Direction (`PROJECT_DIRECTION.md`)** — Standing goals, architecture bets, and engineering philosophy shared across every turn. The historical `.pi/direction.md` is read-only when the authoritative file is absent.
- **Decision Cards** — When a next step involves an unsettled one-way-door choice (stack, architecture, data model, product scope), **Build** pauses and surfaces an executive-brief Decision Card (`1 of N` stepper, collapsed evidence, `Rule:` callout, `Dig deeper`, `Let Pi decide`, and optional `Add choices to Project Direction`) instead of silently guessing.
- **Build / Maintain / Auto Loop** — Read-only, fresh-context discovery proposes **one** concrete next step at a time. **Auto** runs while tasks make observable progress. It checks Maintain after three steps and pauses for a decision, no proposal, a repeated task description, no observed file changes, a milestone change, a failure or `Stop`.
- **Live Observability Without Log Exhaust** — Consecutive tool/thinking steps collapse into compact **Activity Groups**, a single-line **Thinking** & **live code-streaming ticker** shows what the model is writing right now, and an optional **`update_plan` checklist** tracks plain-English progress above the composer.
- **Full Native Workbench** — `Chat` | `Review` (single-column scrollable git diff feed with `Stage`/`Unstage`, `Commit all`, `Undo commit`, `Discard`, `Reviewed`) | `Files` (instant lazy folder tree + line-numbered viewer) + toggleable **Terminal drawer (`⌘J`)**, **Multi-workspace sidebar**, **Settings presets**, **Screenshot paste (`⌘V`)**, and **safe local auto-commit** on verified tasks.

## Desk, workspaces, and decisions

Desk lives above Workspaces and keeps its own persistent conversation under `~/.pi/desk/sessions`. Start by talking naturally: “What should we improve?”, “What do you think of this screenshot?”, or “Investigate Gather reconnect problems.” Desk defaults to the Director preset from the workspace you opened it from; it can use another saved provider independently.

- **Desk** helps you choose priorities, compare real workspace outcomes, and route work. It does not maintain a second project roadmap.
- **Direction** is the enduring project goal, ordered milestones, and Verify Command. **Build** and **Maintain** are read-only investigation modes. **Tasks** are approved implementation units; their checklist is not a second roadmap. **Auto** continues within the pinned Direction while there is real progress and pauses on decisions, no progress, changed scope or failed verification. **Conversation** is the persistent record of what happened.
- A direct, unambiguous read-only request naming a known workspace starts that investigation without another approval. Other cross-workspace proposals appear in the same conversation. Say “go ahead” to approve the one exact pending proposal in the most recent turn, or select it inline; ambiguous confirmations do not run anything. Desk may acknowledge a casual message with one attached emoji instead of a reply.
- Ask Desk to start a new project from an idea. It proposes the exact new folder directly under Documents, initial Direction and optional read-only Build; one confirmation creates an empty Git repository, saves Direction, registers the workspace and keeps you in Desk. Existing folders are never overwritten. Writes to Direction use the exact approved document and reject stale edits. Consequential actions still require explicit authorization.
- To change your mind about running work, say “Stop task for <workspace name>” or “Stop work on <workspace name>” in Desk. This targets one registered workspace, not unrelated jobs. The receipt requests Stop; wait for the actual outcome if verification or commit is already closing out. Any interrupted edits remain available for recovery review rather than silently rolling them back.
- Desk can inspect actual eligible Git-visible source files and recent/worktree diffs without approvals. Direct source reads use the workspace's already configured Builder provider only when it matches Desk's provider; otherwise Desk can ask a fresh read-only investigator using the Builder and receive its cited findings. No arbitrary shell, writes, projects outside the registered workspace, hidden/private metadata, symlinks, or hardlinks. The investigator has no delegation or task tools. Source text is not persisted in Desk tool receipts or replayed to another provider; the conversation retains findings. Sensitive-looking source is withheld, but ordinary source may still contain confidential information. Cross-provider investigator summaries are model output and can quote parts of the source; use providers you trust with source-derived findings.
- Current Git revision, dirty state, local tags and running bundle version are observed separately from historical worker findings and actual verification. Local tags do not prove a hosted release. Desk can read the exact linked worker's reported findings, not treat them as a passing check.
- When a workspace is busy, approving a Direction change records a durable queued write. It applies when the current task/check settles, against the exact earlier document, without asking again. If the document changed independently, Desk reports the conflict instead of overwriting it. The active task keeps its original assumptions and verification; structured worker writes to Direction use the same compare-and-swap. Shell commands run with normal process permissions, not an OS sandbox. An explicit request such as `Can you set up a task for Project to fix the retry count?` starts the exact user-authored task on the uniquely named workspace without a second approval. Immediately following it with “update the direction too” or “keep the roadmap in sync too” records that task as an additive milestone, preserving the existing roadmap and Verify Command. Ordinary questions remain conversations; genuinely ambiguous scope needs clarification. Direct task edits use root-confined typed read/write/edit, not arbitrary model shell commands. Recognized existing slash-containing relative paths in an explicit task restrict writes to those paths; this is not full natural-language scope parsing. The worker re-checks the approved Direction and Git revision before starting. Saved verification still runs project code with normal process permissions, not an OS sandbox.

### Proactive Desk (optional)

Settings can enable reviews on observed workspace changes and a chosen periodic interval. Agent Max must be running; overdue reviews resume when reopened. Review findings and actual outcomes remain in the same Desk conversation. Desk does not start a cloud service or an autonomous agent-to-agent loop.

Standing Build/Maintain permissions are read-only and de-duplicated against observed evidence. One-use Task/Auto permissions require the exact workspace, full current Direction, and explicitly allowed paths; a Task also requires the precise prompt. They can be revoked in Settings. Rust checks the permission again before further writes, verification, and Auto continuation. Model-chosen shell commands are disabled for scoped standing tasks. The trusted saved Verify Command still runs project code with normal account privileges; this is not an OS sandbox. Changing Direction invalidates the scope.

Durable observations and actual worker receipts are independent of chat deletion. Desk can query historical checks, decisions and outcomes without treating a model's claimed completion as proof.

### Self-update

Open your Agent Max source checkout from the project's GitHub repository and ask Desk to prepare a verified update. Desk proposes the separate candidate build, runs the full verification and packaged smoke checks, and leaves the currently running app untouched. Install & restart is a separate explicit decision once the candidate has passed. Let active tasks finish, pause Auto, and exit active terminal shells first.

A local deterministic updater checks both signed bundle identities, waits for the old app and workers to exit, then atomically replaces the app. The new app must restore the exact Desk thread/drafts and acknowledge healthy native startup before installation is accepted. A startup failure restores the prior known-good app and the same handoff. Existing project recovery checkpoints and permissions stay on disk.

## Working with milestones

Build proposes a roadmap when a project has none. Mark a single heading in the root `PROJECT_DIRECTION.md` as `### Milestone 1 (CURRENT): Title` and follow it with an `Exit criteria:` line. Build, Maintain and Auto use that scope. Settings lets you choose any saved Director preset for discovery, including its own endpoint, model and key. Leave it blank to use the Builder provider. A vague one-line goal can bootstrap into a roadmap through the same Decision Cards.

When a milestone is ready, the advance card names the exact transition. Check the evidence and choose **Stay here** or confirm completion. Rust checks the document again and updates only the status words. The final milestone becomes DONE. Review the edit in Git. Auto pauses when a roadmap has no CURRENT milestone.

Approved tasks run the shell command under `## Verify Command` before local auto-commit. Use one command line, a clearly delimited inline command or a fenced shell block; explanatory prose after an inline command is not executed. The root document is authoritative; a legacy preference can be read only when no authoritative document exists. Failures return both output streams to the builder for another attempt. Stop or Escape cancels the run. With no command configured, the task is explicitly unverified and never auto-committed. A check is tied to the actual Git-visible revision; unrelated edits or commits do not inherit an old pass. Only approve work in trusted projects. Verification runs with your account permissions and its output can reach your model provider. If verification returns the same failure with the same observed file contents twice, the task pauses.

Auto-commit records direct writes and edits to previously clean paths. Unrelated pre-existing changes stay local. Changes from shell commands, conflicting edits or a changed Git tip can leave the task in Review for manual commit. **Commit all** includes other local changes. **Undo commit** requires the recorded Agent Max tip on the same branch and checks local remote-tracking refs. It moves the branch back while retaining the index and working files.

Each thread keeps its latest interrupted approved task in `.pi/sessions/<id>/pending.json`. After interruption, **Resume with read-only review** inspects the workspace and can propose remaining work. Check command results and Git history before approving. Dismiss clears the checkpoint and leaves your files alone.

Switch workspaces while a turn runs. Pulsing dots show activity, and a badge marks a finished turn or pending decision. Drafts and attachments stay with each thread while the app is open. Use ⌘N for a new thread, ⌘K to search threads and files, ⌘1/2/3 for Chat, Review and Files, and ⌘J for the interactive terminal.

## Long threads and background work

Filter the sidebar by title. Hover a thread and click the pencil to rename it. Enter or leaving the field saves, Escape cancels, and an empty name restores the automatic title. Names live in `.pi/sessions/<id>/title.txt`. Returning to the app refreshes git changes, expanded folders and the selected file. Signed app bundles request silent banners for background work and decisions. System notification settings control delivery. Unbundled and unsigned builds use the Dock and sidebar without calling UserNotifications.

The composer shows provider-reported prompt and completion usage, or stays blank when unavailable. Cost is shown only when complete usage and matching model catalog prices are known; this is calculated catalog cost, not a billing invoice. The GUI checks the matching model in `/models`. Override the context window with a positive numeric `context_tokens` in `.pi/settings.json` or set `AGENT_CONTEXT_TOKENS`. The harness reserves a quarter of a known limit and uses observed bytes per token for each model. Without a known limit the default budget is 192 KiB. Set `AGENT_CONTEXT_BUDGET` to cap outgoing message bytes. Above 80% of the budget the harness shortens older tool outputs first, retaining the beginning and end. It drops whole old turns or completed tool groups as needed and retains a short original request when it fits alongside recent turns. The session log stays intact. Desk runtime observations travel only with the current model turn, not as repeated historical workspace snapshots; the user’s chat and historical decisions remain in its transcript. A provider context error before streaming triggers a smaller request. If the system prompt, current input and latest tool group cannot shrink further, the error is shown.

Workspace source tools can locate whole lexical identifiers with surrounding matching lines and read a specific line range verbatim rather than loading an entire file. Desk and its read-only investigator can also search exact identifier boundaries. These are source-grounded navigation aids, not a language-specific semantic index: comments and strings can match, and no additional cache or source-of-truth is introduced.

## Architecture

Four Rust crates with zero JavaScript build toolchain:

- `crates/protocol` — Additive, provider-agnostic NDJSON wire protocol shared between the GUI and `agent-core`.
- `crates/agent-core` — Local Rust agent runtime: streaming OpenAI-compatible SSE client (with `reasoning_content` + live tool-call streaming previews), workspace-jailed tools (`read`, `ls`, `grep`, `find`, `edit`, `write`, `exec` with process-group cancellation, `update_plan`, `propose_task`), crash-safe append-only JSONL session transcripts (`.pi/sessions/<id>/events.ndjson`), PTY terminal, and bounded git worktree helpers.
- `crates/updater` — Separate deterministic macOS update handoff. Validates signed bundle identities, waits for actual worker exit, atomically exchanges the bundles, checks native startup, and restores the known-good app if startup fails.
- `crates/gui` — Thin native macOS AppKit shell (`objc2`, `NSWindow`, dark appearance, native App/Edit menu for `⌘C/V/X/A/Z/Q`, `NSOpenPanel`) hosting a single full-window `WKWebView` with embedded HTML/CSS/vanilla JS compiled straight into the binary.

## Quick Start (macOS)

### Download a Prebuilt Release
Grab `Agent-Max-macOS-arm64.dmg` (or `.zip`) from the [Releases](https://github.com/MaxHastings/agent-max/releases) page, drag **`Agent Max.app`** into `/Applications`, and launch it.

> **Note:** Prebuilt preview bundles are ad-hoc signed. If macOS Gatekeeper warns on first launch, right-click `Agent Max.app` → **Open**, or run:
> ```bash
> xattr -dr com.apple.quarantine "/Applications/Agent Max.app"
> ```

### Build From Source

Requires Rust (`rustup`) on macOS 13+:

```bash
git clone https://github.com/MaxHastings/agent-max.git
cd agent-max

# Build the worker for integration tests and run the suite
cargo build -p agent-core
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Build a self-contained native release bundle at target/release/Agent Max.app
./scripts/bundle-macos.sh
# Python 3, an active macOS desktop and a local mock provider (no API key needed)
./scripts/smoke-macos.py --bundle
./scripts/smoke-first-launch.py
./scripts/smoke-update.py
./scripts/smoke-updater-helper.py
# Add --manual to select, paste and drop a PNG yourself.
open "target/release/Agent Max.app"
```

### Configure a Provider

1. Click **Settings** (bottom-left) or the top-right provider pill.
2. Enter your OpenAI-compatible **Provider Base URL** (e.g. `http://127.0.0.1:11434/v1` for Ollama, `http://127.0.0.1:1234/v1` for LM Studio, `https://api.openai.com/v1`, or your local Strata endpoint), **Model**, and optional **API Key**.
3. Optionally save named **Presets** to switch between local and hosted models in one click.

Settings are saved per-workspace in `.pi/settings.json` with a global fallback at `~/.pi/settings.json` (and `AGENT_BASE_URL` / `AGENT_MODEL` / `AGENT_API_KEY` env vars).

### Offline Smoke Test (No Model Needed)

```bash
# Terminal 1 — starts a local recorded SSE fixture server and prints its URL
cargo run -p agent-core --bin fixture_server

# Terminal 2 — launch the GUI against the printed URL
AGENT_BASE_URL=http://127.0.0.1:<port> AGENT_MODEL=fixture-model cargo run -p gui
```

## License

MIT — see [LICENSE](LICENSE).
