//! A joiner's view for Global catch-up: how a whole-Cluster observation is read, the
//! joiner's own record, and removing an Ingress Proxy it doesn't take.

mod lifecycle;
mod observe;

pub use lifecycle::{participating, retire_ingress_proxy, retire_once_listed_off};
pub use observe::{Live, ServerNames};
