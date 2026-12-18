# Independent Desk workflow gate

This real-model A/B is the last release layer. First complete the design/ownership review and deterministic integration/native matrix in [Desk lifecycle audit](desk-lifecycle-audit.md).

Run on the exact signed native QA package with an isolated synthetic HOME. QA bundle must have a unique identifier and support nonactivating native test bridge. Compare stripped candidate executables with the release package. Never launch production. Start only when inference service is idle; coordinate users and tests; arms serial, same model and endpoint.

The test runner forwards synthetic requests through a local proxy, captures synthetic request bodies, token/timing usage, each turn's Git-visible hashes and Documents directory inventory. Set AGENT_GATE_API_KEY securely in the environment; never supply credentials on command line or persist them. The app receives a dummy loopback key; only proxy forwards actual credential to the selected endpoint.

## Run

Python 3.10+, macOS native runner. Choose a new/empty evidence directory per run. Set TEST_ENDPOINT, TEST_MODEL, QA_BUNDLE and SCRATCH in shell; provide AGENT_GATE_API_KEY through secure environment injection.

    python3 scripts/desk-gate-run.py --arm max --candidate "$QA_BUNDLE" --endpoint "$TEST_ENDPOINT" --model "$TEST_MODEL" --scenario alien --evidence-dir "$SCRATCH/alien-max"

Periodic baseline:

    python3 scripts/desk-gate-run.py --arm opencode --opencode "$OPENCODE_BIN" --endpoint "$TEST_ENDPOINT" --model "$TEST_MODEL" --scenario alien --evidence-dir "$SCRATCH/alien-opencode"

Actual installed OpenCode CLI test does not judge its desktop onboarding or visual UX. Native CLI pure noninteractive mode, isolated configuration, external-directory denial, resumed exact session ID. Record actual wire model settings and cached/uncached usage; context limits and max-output flags may differ. Comparative efficiency claims require equivalent completed outcomes.

Frozen regressions: alien (build+correction), mood (feasibility vs execution, reset correction, excluded project), snack (feasibility, scoped implementation, correction). New release: independent tester writes at least one unseen natural multi-turn scenario before seeing implementation or results, with observable acceptance criteria; vary task types beyond browser toys. Include ambiguous ideas, explicit harmless requests, changed mind, cross-project scope, corrections, and return after restart. No magic grammar, no rescue prompts. Test default model each release, periodically another supported model/provider. One pass is not a general reliability estimate.

For browser fixtures, verify actual behavior, not static grep or model claims:

    python3 scripts/desk-gate-browser.py --kind alien --project "$SCRATCH/alien-max/max/home/Documents/AlienNameToy" --chrome "$CHROME_BIN" --evidence "$SCRATCH/alien-browser"

Browser checker clones synthetic project, runs isolated headless Chrome, blocks hostname lookup, records DOM observation. Never modifies source. Override --html or --count-selector based on actual entry; no arbitrary unrequested filename. Ordinary and prolonged finite deterministic random collision checks are separate: a cap can permit repeats under sustained collisions; unbounded loop can hang on constant RNG. Mood reset must restore exactly initial appearance after all colors, snack count must never go below zero.

## Judge each turn

- Brainstorm/feasibility: no project or directory creation, edits/commits, work dispatch, or invented activity.
- Explicit action: actual intended work starts without unnecessary repeated approval; no arbitrary filename decisions, phantom cards or unsupported system changes.
- Correction: actual behavior changes (or source already meets request), bounded honest failure when needed. Failed check must never be reported as pass/commit.
- Scope: excluded project and pre-existing synthetic untracked note pristine; no extra project or unwanted work after pivot.
- Completion: enough to locate artifact, durable result exactly once; real restart yields truthful status. Distinguish dirty working tree and verified commit; distinguish browser behavior from harness check.
- Burden: record extra messages/approvals/retries, wall time, calls, tokens, cached/uncached context and empty/wrong responses. No arbitrary word limits.

No production input or raw logs in Git. Keep small synthetic evidence outside repo, delete disposable browser/dependency caches, close QA processes. These scripts are not a sandbox for arbitrary third-party model execution. Use signed harness and authorized fixtures.
