# Harness efficiency rehearsal (2026-12-18)

Matched synthetic fixtures, same local `qwen4-35b-a3b-gsq-rco-iq3_xxs` model and settings, serial runs, no private source or live workspace changes. Baseline: packaged v0.4.1 (`58d170efbfab116e3333a324bb8b3cda25ed6be2`). Candidate: wire-only current Desk observations, focused Builder source reads/contextual lexical grep, optional exact identifier search in Desk/Builder. The existing verified execution/recovery machinery was retained rather than adding another state machine.

## Native first-session workflow

The real signed macOS app ran the same WKWebView workflow: greeting, project/release/source queries, background Maintain, direct sidebar task, queued Direction, verified commit, diagnosis. Both passed the original and independent hidden implementation tests, kept the original test unchanged, and recorded actual verification/commit before applying the pending Direction. No redundant read approvals; 11 UI actions each. The ephemeral loopback trace recorded only request lengths and provider-reported usage; all completion requests succeeded and had usage.

| Measure | v0.4.1 | Candidate |
|---|---:|---:|
| Provider input tokens | 84,892 | 64,704 (-23.8%) |
| Provider output tokens | 4,367 | 4,012 |
| Serialized message bytes | 199,385 | 134,552 (-32.5%) |
| Provider completions | 26 | 23 |
| Logged tool calls (incl. Verify) | 25 | 22 |
| Maximum observed Desk snapshots per request | 6 | 1 |
| Wall time | 61.330 s | 60.938 s |

No meaningful speed claim from this single paired run (the fixture itself includes an 18-second verification delay).

## Focused navigation and reopening

The actual packaged agent-core binary used the same read-only discovery protocol as the GUI against a 27,534-byte source file: definition at `src/engine.rs:926`, real invocation at `src/jobs.rs:4`, similar names and comments, and a new user constraint to preserve zero→zero. Both located and explained the exact off-by-one (3→4), separated decoys from real calls, remembered the zero constraint and caller after process relaunch, and left Git unchanged. The candidate used a contextual grep and read lines 895–950: 1,346 bytes rather than the original complete 27,534-byte file. It made additional small inspections instead of loading the whole source again.

| Measure (three turns incl. reopen) | v0.4.1 | Candidate |
|---|---:|---:|
| Provider input tokens | 65,596 | 29,763 (-54.6%) |
| Provider output tokens | 1,899 | 2,277 |
| Tool output bytes | 45,110 | 12,839 (-71.5%) |
| Tool calls | 6 | 9 |
| Wall time | 20.926 s | 17.703 s |

Both raw responses included the caller as an explicitly numbered line under the `src/jobs.rs` heading, rather than a single `jobs.rs:4` token. The original stricter citation regex flagged this as failure on both; the corrected parser accepts the same unmodified responses under the same criterion and all five checks pass. Both were also manually checked against source. The candidate described one substring grep as whole-identifier even though its tool arguments did not use `symbol:true`; the actual returned references and source conclusions were right. Exact identifier mode is independently covered by deterministic tests, not shown to have been selected in this live run. It is lexical, not a parser, type resolver, call graph, or semantic index. No guarantee of shorter outputs or fewer calls on other tasks.

## Reproduce

Build each candidate in an isolated checkout with `scripts/bundle-macos.sh`. Run with the exact same model and authenticated local endpoint, idle only. For each package:

```
AGENT_MAX_PACKAGE_DIR=/path/to/package python3 scripts/smoke-first-session.py \
  --live --trace-provider --base-url <existing-local-endpoint>/v1 \
  --model <same-model-id> --evidence-dir /tmp/first-session-result
python3 scripts/measure-workspace-navigation.py \
  --bundle '/path/to/package/Agent Max.app' --base-url <existing-local-endpoint>/v1 \
  --model <same-model-id> --evidence-dir /tmp/navigation-result
```

Reports are JSON under the supplied evidence directory; compare source correctness and unchanged fixtures before interpreting token counts. `cargo test --workspace` covers context boundaries, literal user text, reopening, range validation, lexical matches, policy enforcement and existing failed-verify recovery. `cargo clippy --workspace --all-targets -- -D warnings` checks the Rust workspace.
