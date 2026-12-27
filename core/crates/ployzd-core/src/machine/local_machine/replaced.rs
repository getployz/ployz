//! Leaving out the signed versions a newer one replaced, before they admit a new copy, and
//! recording the versions that change the copies here without making one.

use ployz_core::{
    ApplyVersionsRequest, ContainerKind, KeptServiceVersion, Namespace, QualifiedService,
    RecallVersionsRequest, ResolvedServiceSpec, ServiceId, VersionsApplied,
    authority::{
        AuthorityRefusal, Budget, PayloadDigest, ServiceVersion, Signed, Timestamp, VersionId,
        deploy::Creation,
        version::{self, MAX_CHECKED, VersionAdmitted},
    },
};
use ployz_decide::replaced_version::{Repeated, Standing, repeats, standing};

use super::{Error, LocalMachine, admission::Admit};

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
            rule: None,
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
        let mut never_ran = true;
        for (at, (version, (signed_at, here))) in request.versions.into_iter().zip(open).enumerate()
        {
            let there = peers.rows.iter().filter_map(|peer| peer.get(at));
            let memories: Vec<_> = there.copied().chain([here]).collect();
            never_ran &= memories.iter().all(|memory| memory.last_run.is_none());
            match standing((signed_at, now), memories, peers.silent.is_empty()) {
                Standing::Stands => continue,
                Standing::Replaced => {}
                Standing::Unknown => waits = true,
            }
            left_out.push(version);
        }
        if waits && left_out.len() == asked {
            return Err(if never_ran {
                Error::ApprovalWaits(peers.silent)
            } else {
                Error::ServersSilent(peers.silent)
            });
        }
        Ok(approved.without_replaced(&left_out))
    }

    /// What a new copy of `spec` repeats of the copies already serving on every Server. One
    /// that doesn't answer, or is too old to say, names none.
    ///
    /// # Errors
    /// Returns when this Machine's own record can't be read.
    pub(super) async fn repeats_serving(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
    ) -> Result<Repeated, Error> {
        let (Ok(docker), Some(digest)) = (self.docker(), crate::docker::runs(namespace, spec))
        else {
            return Ok(Repeated::default());
        };
        let request = RecallVersionsRequest {
            namespace: namespace.clone(),
            service: spec.name.clone(),
            service_id: spec.service_id,
            versions: Vec::new(),
            rule: None,
        };
        let here = docker.specs().serving_copies(request.clone()).await;
        let mut serving = here.map_err(crate::docker::Error::from)?;
        match self.peers_recall(&request, &[]).await {
            Ok(peers) => serving.extend(peers.answers.into_iter().flat_map(|peer| peer.serving)),
            Err(error) => {
                tracing::debug!(%error, "could not ask the other Servers what serves");
            }
        }
        Ok(repeats(digest, &serving))
    }

    /// Record the first use of each of `request`'s versions, which changes the copies In here
    /// without making one, so it ends as any other once a newer version replaces it. A version
    /// some Server already remembers is left as it is, so sending one again never brings back
    /// a version that was replaced. While a Server doesn't answer, none is recorded.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] when no key trusted here signed any of them, and as
    /// [`Self::without_replaced`] for an unreadable record or a Server that didn't answer.
    pub async fn apply_versions(
        &self,
        request: ApplyVersionsRequest,
    ) -> Result<VersionsApplied, Error> {
        let before_asking = Timestamp::now();
        let record = self.record();
        let applied = version::verify_applied(
            &request.versions,
            &record.trusted_keys(),
            self.cluster_key(record.phase()),
        )
        .map_err(Error::DeployRefused)?;
        let specs = self.docker()?.specs();
        for (body, version) in applied {
            let service = QualifiedService::new(body.namespace, body.service);
            let serving = specs.serving(&service).await;
            let Some(service_id) = serving.map_err(crate::docker::Error::from)? else {
                continue;
            };
            let asked = RecallVersionsRequest {
                namespace: service.namespace.clone(),
                service: service.name.clone(),
                service_id,
                versions: vec![VersionId::of(&version)],
                rule: None,
            };
            let peers = self.peer_version_memories(&asked).await?;
            if !peers.silent.is_empty() {
                return Err(Error::ServersSilent(peers.silent));
            }
            if (peers.rows.iter().flatten()).any(|memory| memory.last_run.is_some()) {
                continue;
            }
            let kept = self
                .kept_with(&service, (service_id, body.digest), &version)
                .await?;
            specs
                .apply_version((service, service_id), &version, kept, before_asking)
                .await
                .map_err(crate::docker::Error::from)?;
        }
        Ok(VersionsApplied {})
    }

    /// The version this Machine keeps of the digest `version` signs, with `version` first
    /// among its signatures, so a copy a drain moves runs under both. `None` when none is
    /// kept, or `version` would not admit that copy.
    async fn kept_with(
        &self,
        service: &QualifiedService,
        (service_id, digest): (ServiceId, PayloadDigest),
        version: &Signed<ServiceVersion>,
    ) -> Result<Option<KeptServiceVersion>, Error> {
        let kept = self.docker()?.specs().kept_versions(service_id).await;
        let mut kept = kept.map_err(crate::docker::Error::from)?.into_iter();
        let Some(mut kept) = kept.find(|kept| kept.digest == digest && !kept.signed.is_empty())
        else {
            return Ok(None);
        };
        kept.signed.insert(0, version.clone());
        if kept.signed.len() > MAX_CHECKED {
            kept.signed.remove(1);
        }
        let creation = Creation {
            service: &kept.spec.name,
            kind: ContainerKind::ServiceContainer,
            spec: &kept.spec,
        };
        let admitted = self
            .versions_admit(
                (&kept.namespace, creation, kept.source_built.as_ref()),
                service,
                &kept.signed,
                &mut Budget::default(),
                Admit::Check,
            )
            .await?;
        let admits = admitted.is_ok_and(|(_, _, verified)| verified.contains(version));
        Ok(admits.then_some(kept))
    }
}
