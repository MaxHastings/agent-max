# Agent Max v0.4.3 (build 10)

Desk's action path is rebuilt around native foreground capabilities. The previous experimental grammar, intent classifier, exact-phrase interception and duplicate approval routing are removed. The conversation model understands natural requests and choices; the native host checks effect scope, invocation identity, workspace/job identity, revision, recovery, cancellation and expiry, and returns actual recorded results before conversation continues.

- Exclusive fresh workspace creation with a neutral goal, without overwriting existing data.
- Foreground Build, Maintain, scoped Task and Auto, and exact targeted Stop through one native effect protocol.
- Actual worker outcomes routed to the originating Desk conversation, with durable deduplication across reopening.
- Exact linked product choice/work/roadmap continuation, single-use and pinned to discovery basis. New executable Verify commands are not silently authorized. Scoped Task/Auto step edits cannot run model shell commands or change Direction.
- Source inspection remains separate from mutation capability; explicit existing standing grants retain their own scope. No new proactive authority is created.

## Verified evidence

Exact product code `30eecd0`: 277 passed Rust tests, strict Clippy, 9/9 native mock gates, 8/8 known real-Qwen novice regression gates (10 measured HTTP 200 requests), and two independent adaptive real-Qwen conversations (16 human turns, 54 measured requests). All three production/isolated QA executable bytes matched after removing signatures. This release changes packaging metadata to build 10, not that product behavior.

See [Desk foreground capability](desk-foreground.md) for test details and remaining limitations. Model judgment can still omit a preference or misunderstand vague intent; no claim of universal natural-language correctness or OS sandboxing. Auto milestone advancement remains workspace-level; pending-choice process-restart replay is not independently native-tested. New executable Verify still requires explicit workspace authorization. The previous grammar/classifier experiment is retained only as historical evidence, not the current implementation.
