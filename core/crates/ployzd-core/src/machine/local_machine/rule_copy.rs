//! Another copy of a version an automatic deploy rule runs, with nothing signed: a drain
//! moves one and a lost replica is made again, whatever became of the rule since.

use ployz_core::{
    ContainerRuntimeObservation, CopyRotation, FindRuleCopyRequest, QualifiedService,
    ResolvedServiceSpec, RuleAdmission, RuleCopyFound, SignedBy,
    authority::{
        PayloadDigest,
        deploy::{content_addressed, placement_signed},
    },
};

use super::{
    Error, LocalMachine,
    admission::{AdmittedBy, KeptKey, KeptSelected},
};

impl LocalMachine {
    /// What a rule admitted the copies of `service` running exactly `spec` under, from a
    /// copy that runs and is In here or on another Server. A version that serves nowhere
    /// answers nothing, so a stopped or left-behind copy makes no more of itself. A
    /// spec bound to where it runs, by a Volume or the host, repeats only on a Server that
    /// runs it.
    ///
    /// # Errors
    /// Returns when this Machine's own copies can't be read. A Server that doesn't answer
    /// vouches for none.
    pub(super) async fn repeated(
        &self,
        service: &QualifiedService,
        spec: &ResolvedServiceSpec,
    ) -> Result<Option<AdmittedBy>, Error> {
        let requested = spec.to_requested();
        let Ok(digest) = PayloadDigest::of(&requested, &service.namespace) else {
            return Ok(None);
        };
        let image_can_change = !content_addressed(&spec.container.image);
        if image_can_change || self.docker().is_err() {
            return Ok(None);
        }
        let request = FindRuleCopyRequest {
            namespace: service.namespace.clone(),
            service: service.name.clone(),
            service_id: spec.service_id,
            digest,
        };
        let found = match self.find_rule_copy(request.clone()).await?.admitted {
            None if !placement_signed(&requested) => self.peer_rule_copy(&request).await,
            found => found,
        };
        Ok(found.map(|admitted| AdmittedBy::Rule {
            service: service.clone(),
            signer: admitted.by.signer.into(),
            rule: admitted.rule,
            generation: admitted.generation,
            issued_at: admitted.by.at,
            selected: admitted.picked.map(|picked| KeptSelected {
                signer: picked.signer.into(),
                issued_at: picked.at,
            }),
            build: admitted.build,
            repeats: admitted.made_at,
        }))
    }

    /// The rule admission of a copy here that is In, running the version `request` names. A
    /// Held copy answers nothing: a drain moves none, and a failed stop-first deploy starts
    /// the old copy itself.
    ///
    /// # Errors
    /// Returns when Docker or the Machine database can't be read.
    pub async fn find_rule_copy(
        &self,
        request: FindRuleCopyRequest,
    ) -> Result<RuleCopyFound, Error> {
        let service = QualifiedService::new(request.namespace, request.service);
        let docker = self.docker()?;
        let copies = docker
            .observation()
            .service_copies(&service.namespace, request.service_id)
            .await?;
        for copy in copies {
            if copy.rotation != CopyRotation::In {
                continue;
            }
            let id = &copy.container_id;
            let Some(AdmittedBy::Rule {
                service: admitted,
                signer,
                rule,
                generation,
                issued_at,
                selected,
                build,
                ..
            }) = docker.lifecycle().admitted_by(id).await?
            else {
                continue;
            };
            let Some(spec) = docker.observation().spec(id).await? else {
                continue;
            };
            let digest = PayloadDigest::of(&spec.to_requested(), &service.namespace);
            if admitted != service
                || digest.ok() != Some(request.digest)
                || !matches!(
                    docker.observation().inspect_runtime(id).await?,
                    ContainerRuntimeObservation::Running { .. }
                )
            {
                continue;
            }
            let made_at = docker.specs().made_at(id).await;
            let made_at = made_at.map_err(crate::docker::Error::from)?;
            let signed_by = |signer: KeptKey, at| SignedBy {
                signer: signer.approver(),
                at,
            };
            return Ok(RuleCopyFound {
                admitted: Some(RuleAdmission {
                    rule,
                    generation,
                    by: signed_by(signer, issued_at),
                    picked: selected.map(|picked| signed_by(picked.signer, picked.issued_at)),
                    build,
                    made_at,
                }),
            });
        }
        Ok(RuleCopyFound { admitted: None })
    }
}
