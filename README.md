<p align="center">
  <img src="assets/icon.png" alt="Agent Max icon" width="96">
</p>

<h1 align="center">Agent Max</h1>
<p align="center"><strong>One conversation. Your projects. Real progress.</strong></p>
<p align="center">
  A native macOS coding agent that helps you decide what to build, hands work to your projects, and verifies what actually got done.
</p>

<p align="center">
  <a href="https://github.com/MaxHastings/agent-max/releases/latest/download/Agent-Max-macOS-arm64.dmg"><strong>Download for Mac</strong></a>
  · <a href="https://github.com/MaxHastings/agent-max/releases/latest">Latest release</a>
  · <a href="LICENSE">MIT License</a>
</p>

![Agent Max Desk coordinating priorities and reporting a verified workspace task](assets/screenshots/desk.png)

## Meet Desk

Desk is your ongoing conversation across projects. Brainstorm an app, ask what to improve, or tell Agent Max to investigate a problem in a workspace. It can set up a new project, organize a roadmap, and delegate work while you keep talking. Ask Desk to make or fix something and it can delegate the requested outcome directly, including a local check when one is missing. A follow-up can wait behind current work without a second writer. Explicit whole-roadmap requests continue the agreed milestones; real choices or blockers pause work.

The goal is to make developing software feel like **directing an evolving project**, rather than managing an AI agent one prompt at a time.

## How it works

| | |
| --- | --- |
| **Direction** | The shared goal, milestones and exit criteria for a project, stored in its root `PROJECT_DIRECTION.md`. |
| **Build** | Investigate the source and suggest the next step toward the goal. Plan first; implement when you choose. |
| **Maintain** | Look for concrete defects, unnecessary complexity and reliability problems. |
| **Tasks** | Execute scoped work, inspect real changes, and run the saved verification command. |
| **Auto** | Continue through the current milestone while work is verified and making progress. Pause for decisions, failures, scope changes or completion. |

You decide what matters. Agent Max handles the routine work, and its local runtime records what actually happened: the proposed work, the check result, the Git commit, or the reason it stopped.

![Agent Max workspace showing a completed date-validation task and its active milestone](assets/screenshots/workspace.png)

Every workspace has its own persistent conversation and background worker. Switch projects without losing the work already in flight. When you want the details, open Review, Files or the built-in terminal instead of wading through raw logs.

![Agent Max Review displays the actual Git diff for a camera control change](assets/screenshots/review.png)

*Screenshots are from the native application using illustrative synthetic projects and a controlled demo provider.*

## Get started

**macOS 13+ · Apple Silicon (arm64)**

1. [Download the latest DMG](https://github.com/MaxHastings/agent-max/releases/latest/download/Agent-Max-macOS-arm64.dmg) (or [ZIP](https://github.com/MaxHastings/agent-max/releases/latest/download/Agent-Max-macOS-arm64.zip)).
2. Drag **Agent Max.app** into Applications and open it.
3. In **Settings**, choose an OpenAI-compatible provider, base URL, model and API key if required.
4. Talk to Desk or open an existing Git project. Try: “I want to build a small offline journal. Can you help me set it up?”

Prebuilt bundles are ad-hoc signed, not notarized. macOS may ask you to allow the app to open in Privacy & Security. Only open a release you trust; checksums are included with each release.

### Bring your own model

Connect a local or hosted OpenAI-compatible provider that supports streaming and tool calls. For example:

- A local server such as Strata, llama.cpp, Ollama or LM Studio.
- A hosted OpenAI-compatible endpoint.

The application does not bundle a model or require its own cloud account. Save reusable provider presets; use a different Director preset for planning if you prefer. Model compatibility and output quality vary.

## Built to be small and understandable

- **Native Rust + AppKit + embedded WebKit.** No Electron, Node.js or Chromium. The application bundle is about 14 MB.
- **Local-first workspace state.** Project files, conversations, settings and Git history remain on disk.
- **Verifiable work.** Results are grounded in actual tool events and a saved check, not the model's claim of success.
- **Recoverable execution.** Stop a task and review interrupted edits; verified tasks can produce local Git commits from typed edits and isolated shell outputs without sweeping up unrelated files.

Agent Max is MIT licensed and actively developed. Model replies are not infallible, and task shell commands and model-planned checks run in disposable confined snapshots. Explicitly trusted saved checks retain normal account access outside the live project, which is not a general-purpose OS sandbox. Review changes and only use trusted projects and providers.

## Developers

Build from source on macOS with the Rust toolchain:

```sh
git clone https://github.com/MaxHastings/agent-max.git
cd agent-max
cargo test --workspace
./scripts/bundle-macos.sh
open "target/release/Agent Max.app"
```

- [Architecture and operations](docs/architecture.md)
- [Project workflow and verification](docs/workflow-core.md)
- [Foreground Desk capabilities](docs/desk-foreground.md)
- [Lifecycle audit and release testing](docs/desk-lifecycle-audit.md)
- [Release notes](https://github.com/MaxHastings/agent-max/releases)

## License

[MIT](LICENSE)


### Local development commands

Build and Auto initialize Git metadata in a new project without staging your
existing files. A workspace inside another repository must be opened at that
repository's root. If a required input is intentionally Git-ignored, list its
exact project-relative filename (one per line) in `AGENT_MAX_INPUTS.txt`.
Those regular files are included in exact revision checks and may be read in
the task snapshot; they stay out of commits and cannot be imported as task
outputs. No whole-directory, private-metadata, or outside paths are admitted.

An accepted task has a stable private `$AGENT_MAX_TASK_SCRATCH`, `$TMPDIR`,
and Cargo target/cache. Use these paths for intermediate extraction and build
outputs. The source copy is refreshed per command, and only explicitly
declared regular project outputs are imported. The installed public crates.io
index and package cache are available offline. If a package is missing, the
exact command `cargo fetch` downloads dependencies with a clean private Cargo
environment; other task shell commands remain network-confined. Compiler
diagnostics and pipeline failures are reported, not treated as success.
Verification retains its separate immutable source check.
