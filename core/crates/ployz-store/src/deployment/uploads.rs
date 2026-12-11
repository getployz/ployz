//! Which upload each Service without a source of its own builds from, and which
//! uploads Cloud keeps for that.
//!
//! A Deployment carries one upload, the one Cloud extracts for it. Each Service
//! without a source it targets builds from that upload when it sent one, and
//! otherwise from the one it last built from, which may be older. Without one sent,
//! admission's choice is chosen again as it starts, once the Deployment ahead of it
//! settled. Cloud keeps, per Service, that upload and its latest upload sent, and
//! every upload a Deployment that may still run builds or may start from.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::ServiceName;
use ployz_core::config::{SavedEnvironmentIntent, SavedServiceIntent, ServiceSource};
use ployz_core::{RpcError, UploadDigest};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::{Frozen, Stored, UploadedSource, columns, stored};
use crate::Actor;
use crate::error;
use crate::id::{DeploymentId, EnvironmentId};
use crate::storage::Tx;
use crate::storage::json_text;

/// Which of these Deployments' uploads still build something. Cloud keeps each
/// upload under the Deployment that sent it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct UploadsQuery {
    pub deployments: Vec<DeploymentId>,
}

/// One answer per Deployment the Store has; one it doesn't have is left out.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct UploadsView {
    pub uploads: Vec<HeldUpload>,
}

/// A Deployment's upload, and whether anything still builds from it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct HeldUpload {
    pub deployment: DeploymentId,
    pub environment_id: EnvironmentId,
    /// The upload's digest; none when the Deployment carries none.
    pub digest: Option<String>,
    /// Whether a Service still builds from it, or a Deployment that may still run does.
    pub kept: bool,
}

/// Every Deployment of `environment` that carried an upload, oldest first.
fn uploaded(tx: &mut dyn Tx, environment: &EnvironmentId) -> Result<Vec<Stored>, RpcError> {
    let columns = columns(tx);
    tx.query(
        &format!(
            "SELECT {columns} FROM config_deployment \
             WHERE environment_id = ?1 AND number IS NOT NULL AND upload IS NOT NULL ORDER BY number"
        ),
        &[environment.as_str().into()],
    )?
    .iter()
    .map(|row| stored(tx, row))
    .collect()
}

fn targets(deployment: &Stored, service: &str) -> bool {
    deployment.nodes.iter().any(|node| node.id() == service)
}

/// The digest of the upload `deployment` builds `service` from, by lineage, if it
/// targets it with one.
pub(crate) fn own<'a>(deployment: &'a Stored, service: &str) -> Option<&'a UploadDigest> {
    if !targets(deployment, service) {
        return None;
    }
    match &deployment.service_uploads {
        Some(uploads) => uploads.services.get(service),
        None => deployment
            .summary
            .upload
            .as_ref()
            .map(|upload| &upload.digest),
    }
}

/// The digest of the upload each target Service without a source builds from, by
/// lineage, and how its Deployment chose them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServiceUploads {
    pub(crate) choice: UploadChoice,
    pub(crate) services: BTreeMap<String, UploadDigest>,
}

/// How a Deployment chose the uploads its Services without a source build from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UploadChoice {
    /// It sent the upload every one builds from.
    Sent,
    /// Chosen by lineage at admission, so chosen again as it starts.
    AtStart,
    /// Chosen for good: a retry, which builds from what its source did, or one
    /// chosen again as it started.
    Fixed,
}

/// [`ServiceUploads`] as stored. `sent` and `provisional` are never both set.
#[derive(Serialize, Deserialize)]
struct StoredUploads<S> {
    sent: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    provisional: bool,
    services: S,
}

impl Serialize for ServiceUploads {
    fn serialize<Z: serde::Serializer>(&self, serializer: Z) -> Result<Z::Ok, Z::Error> {
        StoredUploads {
            sent: self.choice == UploadChoice::Sent,
            provisional: self.choice == UploadChoice::AtStart,
            services: &self.services,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ServiceUploads {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stored = StoredUploads::deserialize(deserializer)?;
        let choice = match (stored.sent, stored.provisional) {
            (true, false) => UploadChoice::Sent,
            (false, true) => UploadChoice::AtStart,
            (false, false) => UploadChoice::Fixed,
            (true, true) => {
                return Err(serde::de::Error::custom(
                    "uploads both sent and chosen at start",
                ));
            }
        };
        Ok(Self {
            choice,
            services: stored.services,
        })
    }
}

/// Whether `deployment` applied `service`: it runs the upload it built it from.
fn applied(deployment: &Stored, service: &str) -> bool {
    deployment.run.nodes.get(service).is_some_and(|status| {
        status.applied(deployment.summary.status == crate::DeploymentStatus::Applied)
    })
}

/// Whether `deployment` moved `service` onto the upload it builds it from: it sent
/// that upload, or applied `service`. A retry leaves a Service it didn't apply on
/// its latest, and one that never ran leaves every one. One admitted before uploads
/// were kept per Service may be a retry, so only applying moves it.
fn moved(deployment: &Stored, service: &str) -> bool {
    deployment
        .service_uploads
        .as_ref()
        .is_some_and(|uploads| uploads.choice == UploadChoice::Sent)
        || applied(deployment, service)
}

/// Whether a Deployment admitted now runs after `deployment` has moved `service`:
/// it applied it, or it is running, so the next one queues behind it. A queued one
/// is superseded instead, and one that settled without applying `service` moved it
/// nowhere, whatever it sent.
fn ahead(deployment: &Stored, service: &str) -> bool {
    applied(deployment, service)
        || (deployment.summary.in_flight
            && deployment.summary.status != crate::DeploymentStatus::Queued)
}

/// The upload `service` builds from: its own in the latest Deployment that `moves` it.
fn lineage<'a>(
    deployments: &'a [Stored],
    service: &str,
    moves: fn(&Stored, &str) -> bool,
) -> Option<(usize, &'a UploadDigest)> {
    deployments
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, deployment)| moves(deployment, service))
        .find_map(|(at, deployment)| own(deployment, service).map(|digest| (at, digest)))
}

pub(crate) type SentUpload<'a> = (UploadedSource, &'a [ServiceName]);

/// What a Deployment admitted with `upload` builds its target Services without a
/// source from: the upload it carries, and each such Service's digest by lineage.
/// A new upload is every one's, or only the named ones', each other one keeping
/// the upload it last built from as admission finds it. Without one, the choice is
/// [`chosen`]'s, and it is chosen again as the Deployment starts.
pub(crate) fn admitted(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
    frozen: &Frozen,
    upload: Option<SentUpload<'_>>,
) -> Result<(Option<UploadedSource>, Option<ServiceUploads>), RpcError> {
    let sourceless: Vec<&SavedServiceIntent> = intent
        .services
        .iter()
        .filter(|service| matches!(service.config.source, ServiceSource::Empty { .. }))
        .filter(|service| frozen.targets(&service.id))
        .collect();
    if let Some((_, named)) = &upload
        && let Some(name) = named.iter().find(|name| {
            !sourceless
                .iter()
                .any(|service| service.slug == name.as_str())
        })
    {
        return Err(error::invalid(
            format!("{name} doesn't build from an upload in this Deploy"),
            json!({ "service": name }),
        ));
    }
    if sourceless.is_empty() {
        return Ok((upload.map(|(upload, _)| upload), None));
    }
    let Some((upload, named)) = upload else {
        return Ok(chosen(&uploaded(tx, environment)?, &ids(&sourceless))?
            .map_or((None, None), |(carried, uploads)| {
                (Some(carried), Some(uploads))
            }));
    };
    let (sent, others): (Vec<&SavedServiceIntent>, Vec<&SavedServiceIntent>) =
        sourceless.iter().partition(|service| {
            named.is_empty() || named.iter().any(|name| name.as_str() == service.slug)
        });
    let mut services: BTreeMap<String, UploadDigest> = ids(&sent)
        .into_iter()
        .map(|service| (service.to_owned(), upload.digest.clone()))
        .collect();
    let deployments = match others.is_empty() {
        true => Vec::new(),
        false => uploaded(tx, environment)?,
    };
    for service in others {
        let Some((_, own)) = chosen(&deployments, &[service.id.as_str()])? else {
            return Err(error::invalid(
                format!(
                    "{} has no upload of its own yet: deploy it with an upload first",
                    service.slug
                ),
                json!({ "service": service.slug }),
            ));
        };
        services.extend(own.services);
    }
    Ok((
        Some(upload),
        Some(ServiceUploads {
            choice: UploadChoice::Sent,
            services,
        }),
    ))
}

fn ids<'a>(services: &[&'a SavedServiceIntent]) -> Vec<&'a str> {
    services.iter().map(|service| service.id.as_str()).collect()
}

/// Choose again, as `stored` starts, the uploads admission chose it by lineage: the
/// Deployment ahead of it has settled, so whether it moved each Service is known.
/// The Deployment then carries, and shows, the upload it runs.
pub(crate) fn claimed(tx: &mut dyn Tx, stored: &mut Stored) -> Result<(), RpcError> {
    let Some(ServiceUploads {
        choice: UploadChoice::AtStart,
        services: frozen,
    }) = &stored.service_uploads
    else {
        return Ok(());
    };
    let sourceless: Vec<&str> = frozen.keys().map(String::as_str).collect();
    let deployments: Vec<Stored> = uploaded(tx, &stored.summary.environment_id)?
        .into_iter()
        .filter(|deployment| deployment.summary.id != stored.summary.id)
        .collect();
    let mut services = frozen.clone();
    if let Some((carried, chosen)) = chosen(&deployments, &sourceless)? {
        stored.summary.upload = Some(carried);
        services = chosen.services;
    }
    let uploads = ServiceUploads {
        choice: UploadChoice::Fixed,
        services,
    };
    tx.execute(
        "UPDATE config_deployment SET upload = ?2, service_uploads = ?3 WHERE id = ?1",
        &[
            stored.summary.id.as_str().into(),
            stored
                .summary
                .upload
                .as_ref()
                .map(json_text)
                .as_deref()
                .into(),
            json_text(&uploads).as_str().into(),
        ],
    )?;
    stored.service_uploads = Some(uploads);
    Ok(())
}

/// What `sourceless` Services build from, by lineage among `deployments`: each the
/// upload it last built from, and the newest of those as the one carried, the one
/// Cloud extracts. One with none yet builds from the carried one. None when no
/// Service has one.
fn chosen(
    deployments: &[Stored],
    sourceless: &[&str],
) -> Result<Option<(UploadedSource, ServiceUploads)>, RpcError> {
    // Each Service's own upload, with where its latest Deployment stands.
    let owned: Vec<(&str, usize, &UploadDigest)> = sourceless
        .iter()
        .filter_map(|service| {
            // A Service nothing applied or may still apply has run no upload, so its
            // latest sent is all there is to build.
            lineage(deployments, service, ahead)
                .or_else(|| lineage(deployments, service, moved))
                .map(|(at, digest)| (*service, at, digest))
        })
        .collect();
    // The newest, preferring what that Deployment carried itself.
    let carries = |at: usize, digest: &UploadDigest| {
        deployments
            .get(at)
            .and_then(|deployment| deployment.summary.upload.as_ref())
            .is_some_and(|upload| &upload.digest == digest)
    };
    let Some(newest) = owned
        .iter()
        .max_by_key(|(_, at, digest)| (*at, carries(*at, digest)))
        .map(|(_, _, digest)| *digest)
    else {
        return Ok(None);
    };
    let Some(carried) = deployments
        .iter()
        .rev()
        .filter_map(|deployment| deployment.summary.upload.as_ref())
        .find(|upload| &upload.digest == newest)
        .cloned()
    else {
        return Err(error::corrupt("Deployment upload"));
    };
    let services = sourceless
        .iter()
        .map(|service| {
            let digest = owned
                .iter()
                .find(|(owner, _, _)| owner == service)
                .map_or(newest, |(_, _, digest)| *digest);
            ((*service).to_owned(), digest.clone())
        })
        .collect();
    Ok(Some((
        carried,
        ServiceUploads {
            choice: UploadChoice::AtStart,
            services,
        },
    )))
}

fn kept(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    held: &BTreeSet<DeploymentId>,
) -> Result<BTreeSet<UploadDigest>, RpcError> {
    let deployments = uploaded(tx, environment)?;
    let mut kept: BTreeSet<UploadDigest> = BTreeSet::new();
    for deployment in deployments
        .iter()
        .filter(|deployment| deployment.summary.in_flight)
    {
        kept.extend(
            deployment
                .summary
                .upload
                .iter()
                .map(|upload| upload.digest.clone()),
        );
        kept.extend(
            deployment
                .service_uploads
                .iter()
                .flat_map(|uploads| uploads.services.values().cloned()),
        );
    }
    let saved = crate::review::latest_saved(tx, environment)?;
    let reapplied = saved
        .as_ref()
        .map(|saved| super::applied_state(tx, environment, &saved.intent))
        .transpose()?;
    let mut services: BTreeSet<&str> = saved
        .iter()
        .map(|saved| &saved.intent)
        .chain(reapplied.iter())
        .flat_map(|intent| intent.services.iter())
        .filter(|service| matches!(service.config.source, ServiceSource::Empty { .. }))
        .map(|service| service.id.as_str())
        .collect();
    services.extend(
        deployments
            .iter()
            .filter(|deployment| deployment.summary.in_flight)
            .filter_map(|deployment| deployment.service_uploads.as_ref())
            .filter(|uploads| uploads.choice == UploadChoice::AtStart)
            .flat_map(|uploads| uploads.services.keys().map(String::as_str)),
    );
    for service in services {
        let mut latest = deployments.iter().rev();
        for moves in [moved, applied] {
            kept.extend(lineage(&deployments, service, moves).map(|(_, digest)| digest.clone()));
        }
        kept.extend(
            latest
                .find(|deployment| {
                    held.contains(&deployment.summary.id) && targets(deployment, service)
                })
                .and_then(|deployment| own(deployment, service))
                .cloned(),
        );
    }
    Ok(kept)
}

pub(crate) fn uploads(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &UploadsQuery,
) -> Result<UploadsView, RpcError> {
    let held: BTreeSet<DeploymentId> = query.deployments.iter().cloned().collect();
    let mut found = Vec::new();
    for id in &query.deployments {
        match super::owned(tx, who, id) {
            Ok(deployment) => found.push(deployment),
            Err(refused) if refused.code == ployz_core::RpcErrorCode::NotFound => {}
            Err(refused) => return Err(refused),
        }
    }
    // One copy of each kept upload stays: the newest sent, and any a Deployment that
    // may still run reads.
    let mut newest: BTreeMap<(&EnvironmentId, &UploadDigest), u64> = BTreeMap::new();
    for deployment in &found {
        if let Some(upload) = &deployment.summary.upload {
            let number = deployment.summary.number.unwrap_or_default();
            let at = newest
                .entry((&deployment.summary.environment_id, &upload.digest))
                .or_insert(number);
            *at = (*at).max(number);
        }
    }
    let mut environments: BTreeMap<EnvironmentId, BTreeSet<UploadDigest>> = BTreeMap::new();
    let mut uploads = Vec::new();
    for deployment in &found {
        let environment = &deployment.summary.environment_id;
        let digests = match environments.entry(environment.clone()) {
            std::collections::btree_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(kept(tx, environment, &held)?)
            }
        };
        let digest = deployment
            .summary
            .upload
            .as_ref()
            .map(|upload| &upload.digest);
        let kept = digest.is_some_and(|digest| {
            digests.contains(digest)
                && (deployment.summary.in_flight
                    || newest.get(&(environment, digest)) == deployment.summary.number.as_ref())
        });
        uploads.push(HeldUpload {
            deployment: deployment.summary.id.clone(),
            environment_id: environment.clone(),
            digest: digest.map(|digest| digest.as_str().to_owned()),
            kept,
        });
    }
    Ok(UploadsView { uploads })
}

#[cfg(test)]
#[path = "uploads_tests.rs"]
mod tests;
