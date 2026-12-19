# Agent Max v0.4.10

Desk can now work with existing projects, adjust their direction, and test behavior without changing project files.

- Find existing folders by name and add a uniquely matched folder to your projects when requested. Multiple matches have numbered local choices; finding a folder alone does not register or edit it.
- Explicitly revise a project's saved goal or unfinished roadmap without rewriting completed milestones or the existing verification command.
- Ask for a fresh behavior test, an existing saved verification, or an exact command. These are separate operations; source inspection does not count as executing a test. Temporary behavior checks use confined scratch files and arguments against pinned copied project source. They do not edit the project, commit, or advance milestones.
- A failed model-generated temporary check can receive at most one independent diagnostic and a separate corrected check if the first plan was invalid. Both actual observations are retained. Exact human commands are not substituted. Passing a selected check is evidence, not proof of all behavior.
- An independently declined operation cannot be replaced or rewritten into a different effect in the same turn. Prior actual source/check receipts inform readback; native receipts distinguish work admitted, actual observations, and failures.

Verification: 395 Rust tests, strict Clippy, 305 native gates across 25 isolated packaged scenarios, and independent source/archive review. Final real Qwen evaluation registered existing folders and revised goals with unrelated bytes preserved, and ran meaningful temporary behavior tests successfully in both a frozen and a fresh project. One ambiguous request was answered using source inspection only, explicitly labeled as not runtime-tested. A retrospective question did not start a new check. In a fresh run, a later status reply failed its structured response protocol even though the actual passing receipt remained visible. Local model intent selection and conversational replies remain fallible; these are observed outcomes rather than a guarantee about every phrase.

Download the signed Apple Silicon package. Existing projects, settings and conversations remain in place.
