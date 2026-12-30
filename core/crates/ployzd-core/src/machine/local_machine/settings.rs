//! Write a Cluster setting through the same admission turn as received ones.

use std::time::Duration;

use ployz_core::{
    CertificateHost, ClusterName, HOSTNAME_VERIFY_PATH, ImageResolved, IngressDoors, MachineId,
    PortPublication, RegistryLoginChange, SetRegistryLoginRequest,
    authority::{BackupApproval, BucketApproval, bucket},
};

use super::{Error, LocalMachine, backup::BackupError};
use crate::{
    docker_image::LoginRefused,
    machine::waypost::setting::{CertificateFingerprint, Value},
    owners::{MachineView, ViewedMachines},
};

impl LocalMachine {
    /// Replaces every change to the same subject this Server holds, so an
    /// explicit write also settles a conflict. Returns whether anything changed.
    /// Runs in the caller's authorization turn, so a held request cannot
    /// write after its caller is revoked.
    async fn write_setting(&self, value: Value) -> Result<bool, Error> {
        self.finish_mutation(move |local| async move {
            Ok(local
                .owner
                .mutate(move |store| store.write_setting(value))
                .await??)
        })
        .await
    }

    pub async fn set_cluster_name(&self, name: ClusterName) -> Result<bool, Error> {
        self.write_setting(Value::Name(name)).await
    }

    /// `None` clears the declaration.
    pub async fn set_cluster_doors(&self, doors: Option<IngressDoors>) -> Result<bool, Error> {
        if doors.as_ref().is_some_and(|doors| !doors.is_known()) {
            return Err(Error::Unavailable(
                "This release doesn't know every Door in the change.",
            ));
        }
        self.write_setting(Value::Doors(doors)).await
    }

    /// Keep the customer's original approval. The credentials inside stay
    /// sealed to the Cluster's Sealing Key.
    pub(crate) async fn publish_bucket(&self, approval: BucketApproval) -> Result<(), Error> {
        let record = self.record();
        let verified = bucket::verify(
            &approval,
            &bucket::BucketFacts {
                cluster: record.membership_cluster,
                trusted: &record.trusted_keys(),
            },
        )
        .map_err(BackupError::Refused)?;
        if let (Ok(Some(held)), Some(cluster)) = (
            record.bucket_approval(&verified.record.place(), None),
            record.membership_cluster,
        ) && let Ok(held) = bucket::installed(&held, cluster)
            && held.digest != verified.digest
            && held.record.generation >= verified.record.generation
        {
            return Err(BackupError::Older {
                held: held.record.generation,
                offered: verified.record.generation,
            }
            .into());
        }
        // The caller already holds a turn. Take the record turn only.
        self.owner
            .mutate(move |store| store.write_setting(Value::Bucket(Box::new(approval))))
            .await??;
        Ok(())
    }

    pub(crate) async fn publish_backups(&self, approval: BackupApproval) -> Result<(), Error> {
        self.owner
            .mutate(move |store| store.write_setting(Value::Backups(Box::new(approval))))
            .await??;
        Ok(())
    }

    /// Save the login every Server pulls one registry's images with, or stop using it.
    /// Returns whether anything changed: a login nobody saved takes no room to remove.
    ///
    /// # Errors
    /// Refuses a login no Server of this Cluster could use, one for a registry that may run
    /// on Ployz, and any login while a listed Server can't read one: that Server would miss
    /// every later join and removal too.
    pub async fn set_registry_login(
        &self,
        request: SetRegistryLoginRequest,
    ) -> Result<bool, Error> {
        let SetRegistryLoginRequest {
            change,
            not_on_ployz,
        } = request;
        let host = ployz_core::registry_host(change.host())?;
        if host != change.host() {
            return Err(ployz_core::NotARegistry::Unreadable(change.host().to_owned()).into());
        }
        match &change {
            RegistryLoginChange::Save(login) => {
                if !not_on_ployz && !ployz_core::is_hosted_registry(&host) {
                    return Err(Error::RegistryNotVouched(host));
                }
                let record = self.record();
                let live = self.machines.as_ref().and_then(MachineView::current);
                let view = ViewedMachines::reproject(&record, live.as_deref());
                let (mut older, mut unheard) = (Vec::new(), Vec::new());
                for server in (view.observations.iter()).filter(|row| row.id != record.id()) {
                    let supports = live.as_ref().and_then(|live| {
                        live.supports(&server.id, ployz_core::SET_REGISTRY_LOGIN_CAPABILITY)
                    });
                    match supports {
                        Some(true) => {}
                        Some(false) => older.push(server.name.clone()),
                        None => unheard.push(server.name.clone()),
                    }
                }
                if !older.is_empty() {
                    return Err(Error::ServersCannotReadLogins(older));
                }
                if !unheard.is_empty() {
                    return Err(Error::ServersNotHeard(unheard));
                }
                let unknown = (!ployz_core::is_hosted_registry(&host))
                    .then(|| ployz_core::without_port(&host));
                let served = |name| {
                    live.as_ref().is_some_and(|live| {
                        (record.assignments().iter())
                            .flat_map(|server| live.containers(server).0)
                            .any(|copy| publishes(&copy.resolved_spec.ports, name))
                    })
                };
                if unknown.is_some_and(served) {
                    return Err(Error::LoginNotSaved(LoginRefused::Ployz(host)));
                }
                (self.docker()?.require_usable_login(login).await).map_err(|error| {
                    if let crate::docker::Error::RegistryLogin(refused) = error {
                        Error::LoginNotSaved(refused)
                    } else {
                        error.into()
                    }
                })?;
                if let Some(name) = unknown
                    && is_ployz_server(name).await
                {
                    return Err(Error::LoginNotSaved(LoginRefused::Ployz(host)));
                }
            }
            RegistryLoginChange::Remove(host) => {
                if !self.record().registries().contains_key(host.as_str()) {
                    return Ok(false);
                }
            }
        }
        self.write_setting(Value::RegistryLogin(change)).await
    }

    /// Refuse `ports` that publish the domain of a registry this Cluster keeps a login for:
    /// the login would then go wherever Ployz Cloud points that domain.
    pub(super) fn refuse_kept_registry(&self, ports: &[PortPublication]) -> Result<(), Error> {
        let mut kept = self.registry_logins().into_iter();
        match kept.find(|host| publishes(ports, ployz_core::without_port(host))) {
            Some(host) => Err(Error::DomainKeepsLogin(host)),
            None => Ok(()),
        }
    }

    /// The registries this Cluster keeps a login for now.
    #[must_use]
    pub fn registry_logins(&self) -> Vec<String> {
        (self.record().registries().into_iter())
            .filter(|(_, held)| *held)
            .map(|(host, _)| host.to_owned())
            .collect()
    }

    /// The image tag `image` names now, asked with the login this Cluster keeps for its
    /// registry, and only when it keeps one.
    ///
    /// # Errors
    /// Returns when Docker is unavailable.
    pub async fn resolve_image(&self, image: &str) -> Result<ImageResolved, Error> {
        let record = self.record();
        let Some(login) = record.image_login(image) else {
            return Ok(ImageResolved::NoLogin);
        };
        Ok(match self.docker()?.resolve_tag(image, login).await {
            Some(digest) => ImageResolved::Digest(digest),
            None => ImageResolved::Unread,
        })
    }

    /// `None` hands the hostname back to ACME.
    pub(crate) async fn set_certificate_policy(
        &self,
        host: CertificateHost,
        fingerprint: Option<CertificateFingerprint>,
    ) -> Result<bool, Error> {
        self.write_setting(Value::Certificate { host, fingerprint })
            .await
    }
}

fn publishes(ports: &[PortPublication], name: &str) -> bool {
    ployz_core::explicit_ingress_hosts(ports).any(|host| host.as_str() == name)
}

/// Whether a Ployz Server answers at `name`, however DNS leads there. It catches a person's
/// mistake, so no answer counts as no.
async fn is_ployz_server(name: &str) -> bool {
    let Ok(client) = ployz_core::http_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    let asked = async |scheme: &str| {
        let asked = client.get(format!("{scheme}://{name}{HOSTNAME_VERIFY_PATH}"));
        let mut answer = asked.send().await.ok()?.error_for_status().ok()?;
        let body = answer.chunk().await.ok()??;
        MachineId::parse(std::str::from_utf8(&body).ok()?.trim()).ok()
    };
    let (http, https) = tokio::join!(asked("http"), asked("https"));
    http.or(https).is_some()
}
