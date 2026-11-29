//! The scrubs that keep no plain copy of a sealed value anywhere the Store can still
//! read one: in what a Branch was made with, below a sealer too, and in earlier saved
//! versions. A write that seals a value runs them; [`ledger`] keeps the record of what
//! was ever sealed, which they read.

pub(crate) mod backfill;
pub(crate) mod empty;
pub(crate) mod history;
pub(crate) mod ledger;
pub(crate) mod walk;
pub(crate) mod write;

#[cfg(test)]
mod walk_tests;
