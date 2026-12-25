//! Internal DNS: the daemon publishes answers, and `ployzd dns` serves the last
//! admitted publication on the Machine gateway whether or not the daemon runs.

mod forward;
pub(crate) mod lookup;
mod process;
mod projection;
mod publication;
mod query;
mod service;

pub use process::serve;
pub use publication::Binding;
pub use service::DnsService;
pub(crate) use service::Publish;

pub const PORT: u16 = 53;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::serving::Helper as TestHelper;
