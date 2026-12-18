# Agent Max v0.4.2 (build 9)

This release focuses on lowering the cognitive burden of Desk and its workspace workers, not adding a new subsystem.

- Desk supplies only the current runtime snapshot to the model while preserving the actual conversational history. Portfolio summaries are compact, linked to explicit observation and run identities, and distinguish historical verification from current status.
- Workspace read can focus on exact line ranges; grep can provide nearby lines and exact identifier matches. These are lexical tools, not compiler-semantic navigation.
- A direct named Stop from Desk routes to the exact active worker. A stop request is not a completed cancellation or rollback. A stopped edit remains recoverable; an interrupted verification is not mislabeled a failed check.
- Recent history is paged and compact. Original observations and action transitions remain in the existing journals and can be retrieved by their IDs.
- Approved tasks no longer receive the irrelevant nested proposal tool. Plans remain available for genuinely multi-step work, not mandatory ceremony for every tiny change.

## Evidence and limitations

In isolated native-app synthetic rehearsals with Max's actual Qwen model, the first context changes reduced measured input 84,892 to 64,704 tokens (24%); focused-navigation fixture input fell from 65,596 to 29,763 tokens (55%). In a separate three-workspace workflow on top of the context/Stop changes, lean tool and evidence routing reduced input 30,419 to 22,192 (27%) and output 1,653 to 1,072 (35%); all 13 candidate provider requests returned measured successful responses. These are distinct matched workloads, not additive or universally guaranteed improvements. Two workers completed with verified commits, the named third worker was cancelled without a new commit, unrelated Desk brainstorming completed and history reopened correctly. See the two rehearsal documents for the earlier measurements. Single-GPU queue contention and synchronous nested research still exist.

A separate compiler-aware navigation experiment was intentionally not included: rust-analyzer resolved symbols correctly, but the model did not use either proposed semantic affordance in neutral comparison tasks. No LSP dependency is required for this release.
