// Output goes through `ui`, so `--json` keeps stdout parseable and URL user info is
// masked; tests may print.
#![cfg_attr(
    not(test),
    deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)
)]

mod agent_call;
pub mod cli;
#[cfg(test)]
mod connect_tests;
pub mod enrollment;
pub mod handlers;
mod published;
mod scope;
mod yes;

pub use ployz_client::{
    PinError, agent_login, atomic_file, build, cancellation, ci_key, cloud, cluster,
    cluster_teardown, coded, config_dir, connect, context, deploy, device, dns, drain, env,
    failover, failure, first_key_line, global_catch_up, global_slot, image, ingress, namespace,
    operator, pin_public, private_access, provisioning, recovery_copy, sdk, sealing_backfill,
    sealing_pin, service_move, setup_report, setup_retry, template_catalog, trace, ui, volume,
    volume_recovery,
};

#[cfg(test)]
pub use ployz_client::global_fixtures;

// Shared Machine transport fixtures also exercise the in-process CLI handlers.
#[cfg(test)]
extern crate self as ployz;
