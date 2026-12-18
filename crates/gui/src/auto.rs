//! Auto selects the repeated-work policy of the shared planner.
pub fn prompt(active:Option<&str>)->String{crate::build::work_prompt(protocol::desk::DispatchAction::Auto,active)}
