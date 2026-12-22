# Agent Max v0.5.1

This macOS Apple Silicon patch organizes Desk's request payload so a local inference server can reuse an unchanged conversation prefix. All existing authorization, task, workspace context, and verification rules are preserved.

- Stable capabilities, registered workspaces, and prior dialogue come before turn-specific fields. Repeated messages no longer invalidate the prefix just because the current request or turn number changes.
- Text-only protocol repair uses the same ordering.
- Native smoke checks retain diagnostic evidence when a test exits before the expected commits exist.

The improvement depends on the provider's cache implementation and the conversation. The patch does not reduce the cold context length or guarantee a particular speed.
