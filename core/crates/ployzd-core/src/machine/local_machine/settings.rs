//! Write a Cluster setting through the same admission turn as received ones.

use ployz_core::{
    CertificateHost, ClusterName, IngressDoors, RegistryLoginChange,
    authority::{BucketApproval, bucket},
};

use super::{Error, LocalMachine, backup::BackupError};
use crate::{
    docker_image::Served,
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
    /// Server can't read one: that Server would miss every later join and removal too.
    pub async fn set_registry_login(&self, change: RegistryLoginChange) -> Result<bool, Error> {
        let host = ployz_core::registry_host(change.host())?;
        if host != change.host() {
            return Err(ployz_core::NotARegistry::Unreadable(change.host().to_owned()).into());
        }
        match &change {
            RegistryLoginChange::Save(login) => {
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
                let served = live.as_ref().map_or_else(Served::default, |live| {
                    let copies =
                        (record.assignments().iter()).flat_map(|row| live.containers(row).0);
                    let addresses = view.observations.iter().flat_map(|row| {
                        let endpoints = row.advertised_endpoints.iter().map(|at| at.0.ip());
                        row.public_ip.into_iter().chain(endpoints)
                    });
                    Served {
                        domains: copies
                            .flat_map(|copy| {
                                ployz_core::explicit_ingress_hosts(&copy.resolved_spec.ports)
                            })
                            .map(ToString::to_string)
                            .collect(),
                        servers: addresses.collect(),
                    }
                });
                self.docker()?.require_usable_login(login, &served).await?;
            }
            RegistryLoginChange::Remove(host) => {
                if !self.record().registries().contains_key(host.as_str()) {
                    return Ok(false);
                }
            }
        }
        self.write_setting(Value::RegistryLogin(change)).await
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
