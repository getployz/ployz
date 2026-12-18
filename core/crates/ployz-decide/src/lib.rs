//! The decisions a model check calls instead of re-stating.
//!
//! A decision a model checks is a free function or a small enum machine over plain facts.
//! Time arrives as a `SystemTime` or `Duration` parameter. There is no `tokio`, `std::fs`,
//! `Instant::now`, Docker or SQLite type here, and `clippy.toml` refuses the clock and
//! filesystem calls. Callers map their I/O types to the facts, so the daemon, the CLI and
//! the Store call the same function `ployz-verify` explores.
//!
//! The pure cores `ployz-core` already holds (`issuance_backoff`, `plan`, `shrink_floor`,
//! `RestartPolicy`) stay there.

pub mod backup;
pub mod baton;
pub mod bound_work;
pub mod bridge;
pub mod caddy_load;
pub mod certificate_transfer;
pub mod copy_gen;
pub mod fenced_skip;
pub mod github_build;
pub mod handoff;
pub mod issuance;
pub mod join_consumption;
pub mod member_removal;
pub mod move_budget;
pub mod order;
pub mod owner;
pub mod retired_fence;
pub mod rotation;
pub mod route_acks;
pub mod route_rounds;
pub mod rule_mark;
pub mod sealing_recovery;
pub mod service_floor;
pub mod session_version;
pub mod settings;
pub mod snapshots;
pub mod standing;
pub mod volume_admit;
pub mod volume_delete;
pub mod volume_floor;
pub mod volume_handoff;
pub mod volume_root;
pub mod volume_size;
