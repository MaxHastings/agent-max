# Desk concurrent-work rehearsal (2026-12-18)

## Scope and method

Baseline `1d7008b61d278a0e55bc63dcd4fed3152c7de177` plus test-only native smoke hook; candidate adds targeted Stop, exact cancellation and truthful receipts. Both use actual signed AppKit/WKWebView bundles and isolated synthetic HOME, three registered Git projects (AlphaKit, BetaKit, GammaKit), the same explicit single-project task sent three times, then a changed intent (Stop BetaKit), unrelated brainstorming, settle and reopen. This is a workflow test with tiny tasks, not a large-repository coding benchmark or a claim about one-message arbitrary multi-project dispatch.

Controlled provider holds each post-write request before HTTP headers. Real-model rehearsal uses the same local Qwen model and settings, an authenticated ephemeral loopback trace and no private source. The trace stores complete synthetic request JSON (messages and tool definitions) and request/header/first-delta/finish timings; authorization headers and credentials are excluded. Activity dots indicate active/queued runtimes, not simultaneous GPU decode.

## What the baseline actually did

- Mock: all three workers blocked before response headers; unrelated Desk brainstorm completed in 208ms while all remained active. Existing per-workspace runtimes already avoid cross-workspace harness blocking.
- Mock and Qwen: explicit Stop was routed to conversation instead of a runtime control. All three jobs committed, including the one the operator asked to stop.
- Qwen's Stop response was honest: no Stop tool was available and BetaKit was running. Desk's exact current input confirmed this. On reopen it incorrectly guessed BetaKit had already finished when asked, despite the previous observed running state.
- The unrelated brainstorm's exact baseline request contained 122 user characters, 2,584 current workspace snapshot characters, 2,366 system characters, 924 previous chat characters, and 5,858 serialized tool-schema characters (3,141 provider prompt tokens). Each worker's initial request contained only its own workspace and task/Direction; no other project's names or transcript. The current snapshot remains broad, but does not repeat old snapshots.

## What changed

A direct explicit named Stop is checked against exactly one registered workspace and routed to its existing runtime. No model interpretation, approval card, cross-project cancellation, or rollback. The visible receipt says **Stop requested**, not completed; the matching durable linked dispatch receipt and actual worker terminal event distinguish requested/started/finished/cancelled. Pending recovery remains available for any partial edits. Stop is bound to its exact active turn, and reset/accept/finalization share one ordering boundary. A late Stop cannot cancel the next turn or resurrect an older linked receipt; a commit crossing the close-out boundary remains an actual completed commit. HTTP cancellation polls the same request before headers and during the body, without adding a hard model timeout or retrying a POST. Interrupted verification keeps its output but no fabricated failed check verdict.

## Results

| Real Qwen workflow | Baseline | Final targeted-Stop candidate |
|---|---:|---:|
| Stop reply/receipt | 6,641ms (no effect) | 158ms (request accepted) |
| Unrelated brainstorm | 4,082ms (all 3 active) | 4,057ms (A/C active) |
| Beta new commit | Yes, despite Stop | No; actual cancelled/pending |
| Other two verified commits | Yes | Yes, independent hidden contracts and untouched visible tests |
| Reopen outcome | Incorrectly asserted Beta was already finished when asked | Correctly reports Beta cancelled and A/C verified/committed |

The first candidate replay also passed all four gates (108ms Stop receipt, 4,557ms brainstorm); the exact final package was rerun after the verification-interruption fix. Beta was still briefly active when the final Stop receipt arrived, then actually cancelled during the unrelated brainstorm. The live candidate's Beta source was unchanged when stopped; the mock deliberately lets it write before Stop and preserves the changed file without commit. Neither implies automatic Undo. The live candidate's 2.911s brainstorm first-delta delay followed immediate HTTP headers, confirming real model scheduling/contention still matters; response time did not demonstrably improve. The baseline and candidate token totals (50,322 vs 26,342 prompt tokens; 2,616 vs 1,133 output) are not an efficiency comparison: one intentionally cancelled a worker and the other did not. The trace proxy can discover a disconnect only when transport returns; prompt local cancellation does not guarantee immediate upstream GPU computation termination.

Final candidate also tests controlled Stop during Verify: the killed verification command has no pass/fail verdict and no commit, and the recovery checkpoint remains. Unit/integration coverage checks stale Stop, pre-header response stall, finalization ordering, exact target ambiguity and terminal receipt identity. Existing read-only `investigate_workspace` still performs nested research synchronously within its Desk turn; a long nested research call may still block chat. No new scheduler or speculative asynchronous research subsystem was introduced. Direct named controls are supported, not unrestricted natural-language authority inference. Both baseline and first candidate live brainstorm responses included an unnecessary offer after the requested idea; conversational judgment remains imperfect.

## Reproduction

```
python3 scripts/smoke-desk-multitask.py --bundle '/path/Agent Max.app' --evidence-dir /tmp/baseline-mock
python3 scripts/smoke-desk-multitask.py --bundle '/path/Agent Max.app' --expect-stop --evidence-dir /tmp/candidate-mock
python3 scripts/smoke-desk-multitask.py --bundle '/path/Agent Max.app' --expect-stop --stop-during-verify --evidence-dir /tmp/candidate-verify-stop
# Only when the existing local model is idle; add --live --base-url <local-endpoint>/v1 --model <same-model>.
```

The gate checks actual linked terminal events, tested/committed content fingerprints, one scoped new commit for each continuing project, independent hidden test and unchanged visible test, no new commit plus retained pending state for the stopped project, and a separate Desk turn while continuing jobs remain active. Raw synthetic evidence is in each supplied output directory.
