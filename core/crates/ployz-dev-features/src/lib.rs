//! No code. Every crate here takes this one as a dev-dependency, and its manifest turns on
//! each outside crate's features for all of them, so `cargo test -p` builds the crates two
//! selections share once instead of once for each. `cargo build` and a release never see it.
