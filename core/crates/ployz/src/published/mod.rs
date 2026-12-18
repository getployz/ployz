//! CLI grafting and execution of Cloud-published commands, extending `ployz_client::published`.

mod graft;
mod run;

pub(crate) use graft::attach;
pub use ployz_client::published::*;
pub(crate) use run::{check_scope_env, run, run_on};
