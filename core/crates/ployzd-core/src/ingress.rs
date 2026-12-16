//! Local ingress login, access logs and route evidence.

use ployz_core::{ContainerAddress, ContainerId, QualifiedService};
use ployz_decide::caddy_load::RouteEvidence;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub mod login;

#[cfg(test)]
mod projection;
#[cfg(test)]
mod publication_trace;

/// The run dir's subdirectory the Ingress Proxy's runtime mount shows.
const RUNTIME_DIR: &str = "ingress";
/// Where the Ingress Proxy's runtime mount holds the access log, relative to that mount.
const ACCESS_LOG: &str = "requests/access.log";

/// The access log the Ingress Proxy writes, as the daemon sees it under its `run_dir`.
pub(crate) fn access_log_path(run_dir: &Path) -> PathBuf {
    run_dir.join(RUNTIME_DIR).join(ACCESS_LOG)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublishedRoutes {
    pub count: u64,
    pub evidence: RouteEvidence<QualifiedService, ContainerId>,
    /// `None` while this process can't confirm what Caddy serves.
    pub addresses: Option<BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>>,
    pub with_door: Option<BTreeMap<QualifiedService, BTreeSet<ContainerId>>>,
}

#[cfg(test)]
#[path = "ingress_tests.rs"]
mod tests;
