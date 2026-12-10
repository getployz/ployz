// Output goes through `ui`, so `--json` keeps stdout parseable and URL user info is
// masked; tests may print.
#![cfg_attr(
    not(test),
    deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)
)]

mod agent_call;
mod agent_login;
mod atomic_file;
pub use ployz_connect::{build, connect, context};
mod cancellation;
mod ci_key;
pub mod cli;
mod cloud;
pub mod cluster;
mod cluster_teardown;
mod coded;
mod config_dir;
#[cfg(test)]
mod connect_tests;
pub mod deploy;
mod device;
pub(crate) mod dns;
pub mod drain;
pub mod enrollment;
pub mod env;
pub mod failover;
pub(crate) mod failure;
mod first_key_line;
mod global_catch_up;
#[cfg(test)]
mod global_fixtures;
mod global_slot;
pub mod handlers;
pub(crate) mod image;
mod yes;
pub use image::{PinError, pin_public};
pub(crate) mod ingress;
pub mod namespace;
pub mod operator;
pub(crate) mod private_access;
mod provisioning;
mod published;
mod recovery_copy;
mod scope;
pub mod sdk;
pub mod sealing_backfill;
mod sealing_pin;
pub mod service_move;
mod setup_report;
mod setup_retry;
mod template_catalog;
mod trace;
pub use ployz_ui as ui;
mod volume_recovery;
// Shared Machine transport fixtures also exercise the in-process CLI handlers.
#[cfg(test)]
extern crate self as ployz;
