//! Write a Cluster setting through the same admission turn as received ones.

use ployz_core::{
    CertificateHost, ClusterName, IngressDoors, RegistryLoginChange,
    authority::{BucketApproval, bucket},
    explicit_ingress_hosts,
};

use super::{Error, LocalMachine, backup::BackupError};
use crate::{
    docker_image::Logins,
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
        if let (Ok(Some(held)), Some(cluster)) =
            (record.bucket_approval(None), record.membership_cluster)
            && let Ok(held) = bucket::installed(&held, cluster)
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

    /// Save the login every Server pulls one registry's images with, or stop using it.
    /// Returns whether anything changed: a login nobody saved takes no room to remove.
    ///
    /// # Errors
    /// Refuses a login no Server of this Cluster could use, and any login while a listed
    /// Server can't read one, since that Server would miss every later join and removal too,
    /// or while this one doesn't know what a listed Server runs.
    pub async fn set_registry_login(&self, change: RegistryLoginChange) -> Result<bool, Error> {
        let host = ployz_core::registry_host(change.host())?;
        if host != change.host() {
            return Err(ployz_core::NotARegistry::Unreadable(change.host().to_owned()).into());
        }
        match &change {
            RegistryLoginChange::Save(login) => {
                let record = self.record();
                let Some(live) = self.machines.as_ref().and_then(MachineView::current) else {
                    return Err(Error::Unavailable(
                        "This Server hasn't heard from its Cluster yet. Nothing was saved. Try again in a minute.",
                    ));
                };
                let (mut older, mut unheard) = (Vec::new(), Vec::new());
                let view = ViewedMachines::reproject(&record, Some(&live));
                for server in (view.observations.iter()).filter(|row| row.id != record.id()) {
                    match live.supports(&server.id, ployz_core::SET_REGISTRY_LOGIN_CAPABILITY) {
                        Some(true) if live.read_containers(server) => {}
                        Some(false) => older.push(server.name.clone()),
                        Some(true) | None => unheard.push(server.name.clone()),
                    }
                }
                if !older.is_empty() {
                    return Err(Error::ServersCannotReadLogins(older));
                }
                if !unheard.is_empty() {
                    return Err(Error::ServersNotHeard(unheard));
                }
                let logins = self.logins()?;
                (self.docker()?.require_usable_login(login, &logins).await).map_err(|error| {
                    if let crate::docker::Error::RegistryLogin(refused) = error {
                        Error::LoginNotSaved(refused)
                    } else {
                        error.into()
                    }
                })?;
            }
            RegistryLoginChange::Remove(host) => {
                if !self.record().registries().contains_key(host.as_str()) {
                    return Ok(false);
                }
            }
        }
        self.write_setting(Value::RegistryLogin(change)).await
    }

    /// What this Server opens a registry login with. The domains its Cluster serves come
    /// from every Server's copies, each Server's own record of what it ran, and the rules a
    /// person signed: Cloud alone can remove a copy, but not that it ran.
    pub(super) fn logins(&self) -> Result<Logins, Error> {
        let (docker, record) = (self.docker()?, self.record());
        let mut heard = record.rule_domains();
        if let Some(live) = self.machines.as_ref().and_then(MachineView::current) {
            for server in record.assignments() {
                let copies = live.containers(server).0.iter();
                heard.extend(
                    copies
                        .flat_map(|copy| explicit_ingress_hosts(&copy.resolved_spec.ports))
                        .map(ToString::to_string),
                );
            }
            heard.extend(live.domains().map(ToOwned::to_owned));
        }
        Ok(Logins {
            sealing: docker.sealing().clone(),
            specs: docker.specs().clone(),
            heard,
        })
    }

    /// The registries this Cluster keeps a login for now.
    #[must_use]
    pub fn registry_logins(&self) -> Vec<String> {
        (self.record().registries().into_iter())
            .filter(|(_, held)| *held)
            .map(|(host, _)| host.to_owned())
            .collect()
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
