//! Support code for the GUI window: how it drives the `agent-core` child
//! process, how agent events become transcript rows, and the scripted mock
//! model server used to check the workflow locally.
//!
//! The window itself lives in `src/main.rs`; everything here is usable without
//! opening a window, which is what the tests and the example do.

pub mod agent;
pub mod mock_server;
pub mod transcript;
