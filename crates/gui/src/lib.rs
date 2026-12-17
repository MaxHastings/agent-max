//! Support code for the GUI window: how it drives the `agent-core` child
//! process, how agent events become transcript rows, how the most recent
//! session log is replayed at launch, and the scripted mock model server used
//! to check the workflow locally.
//!
//! The window itself lives in `src/main.rs`; everything here is usable without
//! opening a window, which is what the tests and the example do.

pub mod agent;
pub mod auto;
pub mod build;
pub mod decision;
pub mod markdown;
pub mod maintain;
pub mod mock_server;
pub mod persistence;
pub mod render;
pub mod session;
pub mod terminal;
pub mod transcript;
