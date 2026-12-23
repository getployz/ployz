//! Leaving out the signed versions a newer one replaced, before they admit a new copy.

use ployz_core::{
    Namespace, RecallVersionsRequest, ResolvedServiceSpec, VersionMemory,
    authority::{AuthorityRefusal, version::VersionAdmitted},
};
use ployz_decide::replaced_version::replaced;

use super::{Error, LocalMachine};

impl LocalMachine {
    /// `approved` without the versions of `spec`'s Service another one replaced, asking
    /// every other Server about those with no copy here. All of it on a Machine whose Docker
    /// is unavailable, which makes no copy under any of them.
    ///
    /// # Errors
    /// The outer error is an unreadable record or a Server that didn't answer. The inner
    /// one refuses when every version was replaced.
    pub(super) async fn without_replaced(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        approved: VersionAdmitted,
    ) -> Result<Result<VersionAdmitted, AuthorityRefusal>, Error> {
        let Ok(docker) = self.docker() else {
            return Ok(Ok(approved));
        };
        let mut request = RecallVersionsRequest {
            namespace: namespace.clone(),
            service: spec.name.clone(),
            service_id: spec.service_id,
            versions: approved.admitting().collect(),
        };
        let here = docker
            .specs()
            .recall_versions(request.clone())
            .await
            .map_err(crate::docker::Error::from)?;
        let (versions, here): (Vec<_>, Vec<VersionMemory>) = request
            .versions
            .into_iter()
            .zip(here)
            .filter(|(_, memory)| !memory.held)
            .unzip();
        if versions.is_empty() {
            return Ok(Ok(approved));
        }
        request.versions = versions;
        let peers = self.peer_version_memories(&request).await?;
        let gone: Vec<_> = request
            .versions
            .into_iter()
            .zip(here)
            .enumerate()
            .filter(|(at, (_, here))| {
                let there = peers.iter().filter_map(|peer| peer.get(*at).copied());
                replaced(there.chain([*here]))
            })
            .map(|(_, (version, _))| version)
            .collect();
        Ok(approved.without_replaced(&gone))
    }
}
