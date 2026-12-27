// Output goes through `ui`, so `--json` keeps stdout parseable and URL user info is
// masked; tests may print.
#![cfg_attr(
    not(test),
    deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)
)]

pub mod agent_login;
pub mod atomic_file;
pub use ployz_connect::{build, connect, context};
pub mod cancellation;
pub mod ci_key;
pub mod cloud;
pub mod cluster;
pub mod cluster_teardown;
pub mod coded;
pub mod config_dir;
pub mod deploy;
pub mod device;
pub mod dns;
pub mod drain;
pub mod drive;
pub mod enrollment;
pub mod env;
pub mod failure;
pub mod first_key_line;
pub mod global_catch_up;
#[cfg(any(test, feature = "test-support"))]
pub mod global_fixtures;
pub mod global_slot;
pub mod image;
pub use image::{PinError, pin_image, pin_public};
pub mod ingress;
pub mod lost;
pub mod namespace;
pub mod namespace_clean;
pub mod operator;
pub mod patch;
pub mod private_access;
pub mod provisioning;
pub mod published;
pub mod push_rules;
pub mod recovery_copy;
pub mod sdk;
pub mod sealing_backfill;
pub mod sealing_pin;
pub mod service_move;
pub mod setup_report;
pub mod setup_retry;
pub mod shown;
pub mod staging;
pub mod trace;
pub use ployz_ui as ui;
pub mod volume;
pub mod volume_recovery;

#[cfg(test)]
extern crate self as ployz;

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "a test's expected retry, written out to compare a rendered one against"
)]
pub(crate) fn retry_hint(line: &str) -> ployz_core::Hint {
    ployz_core::Hint::Retry(ployz_core::RetryCommand::rendered(line.to_owned()))
}
