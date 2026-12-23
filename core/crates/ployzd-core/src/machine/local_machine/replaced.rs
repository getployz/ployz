//! Leaving out the signed versions a newer one replaced, before they admit a new copy.

use ployz_core::{
    Namespace, RecallVersionsRequest, ResolvedServiceSpec,
    authority::{AuthorityRefusal, Timestamp, version::VersionAdmitted},
};
use ployz_decide::replaced_version::{Standing, standing};

use super::{Error, LocalMachine};

impl LocalMachine {
    /// `approved` without the versions of `spec`'s Service another one replaced, asking
    /// every other Server about those with no copy here. All of it on a Machine whose Docker
    /// is unavailable, which makes no copy under any of them.
    ///
    /// # Errors
    /// The outer error is an unreadable record, or a Server that didn't answer when no
    /// version stands without its answer. The inner one refuses when every version was
    /// replaced.
    pub(super) async fn without_replaced(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        approved: VersionAdmitted,
    ) -> Result<Result<VersionAdmitted, AuthorityRefusal>, Error> {
        let Ok(docker) = self.docker() else {
            return Ok(Ok(approved));
        };
        let approvals = approved
            .admitting()
            .zip(approved.by.iter().map(|by| by.signed_at));
        let (versions, signed): (Vec<_>, Vec<_>) = approvals.unzip();
        let asked = versions.len();
        let mut request = RecallVersionsRequest {
            namespace: namespace.clone(),
            service: spec.name.clone(),
            service_id: spec.service_id,
            versions,
        };
        let here = docker
            .specs()
            .recall_versions(request.clone())
            .await
            .map_err(crate::docker::Error::from)?;
        let mut versions = Vec::new();
        let mut open = Vec::new();
        for ((version, signed_at), memory) in request.versions.into_iter().zip(signed).zip(here) {
            if !memory.held {
                versions.push(version);
                open.push((signed_at, memory));
            }
        }
        if versions.is_empty() {
            return Ok(Ok(approved));
        }
        request.versions = versions;
        let peers = self.peer_version_memories(&request).await?;
        let now = Timestamp::now();
        let mut left_out = Vec::new();
        let mut waits = false;
        for (at, (version, (signed_at, here))) in request.versions.into_iter().zip(open).enumerate()
        {
            let there = peers.rows.iter().filter_map(|peer| peer.get(at));
            let memories = there.copied().chain([here]);
            match standing((signed_at, now), memories, peers.silent.is_empty()) {
                Standing::Stands => continue,
                Standing::Replaced => {}
                Standing::Unknown => waits = true,
            }
            left_out.push(version);
        }
        if waits && left_out.len() == asked {
            return Err(Error::ServersSilent(peers.silent));
        }
        Ok(approved.without_replaced(&left_out))
    }
}
