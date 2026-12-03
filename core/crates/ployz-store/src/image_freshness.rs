//! What each public tag an Environment's image Services run points to now, beside what
//! they run. Cloud asks each tag's registry for it when a Deployment pins the tag, and
//! again when a read finds its last answer stale.

use std::collections::BTreeMap;

use ployz_core::config::ServiceSource;
use ployz_core::{RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::scope::EnvironmentRef;
use crate::storage::{Tx, now};

/// How long Cloud's last answer for a tag stands before a read asks its registry again,
/// in seconds.
const STALE_AFTER: i64 = 5 * 60;

/// Each image Service of an Environment's Saved State that runs a tag on a public
/// registry, with what it runs and what the tag points to now.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ImagesQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ImagesView {
    pub images: Vec<ImageFreshness>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ImageFreshness {
    /// By the name it runs under.
    pub service: ServiceName,
    /// Its Saved image, a tag.
    pub tag: String,
    /// The digest its last applied Deployment pinned the tag to, `sha256:…`. None when it
    /// hasn't run, or ran the tag unpinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub running: Option<String>,
    /// What the tag pointed to when Cloud last asked. None before it ever asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest: Option<ImageObservation>,
    /// Cloud's last answer is older than it keeps one, or it has none: Cloud asks the
    /// registry again before it answers.
    pub stale: bool,
}

/// The digest a tag pointed to, `sha256:…`, when Cloud last asked its registry, and
/// since when, in Unix seconds.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ImageObservation {
    pub digest: String,
    pub checked_at: i64,
    pub changed_at: i64,
}

/// Keep `digest` as what `tag` points to for `organization` now.
///
/// # Errors
/// Returns a storage error.
pub(crate) fn observe(
    tx: &mut dyn Tx,
    organization: &str,
    tag: &str,
    digest: &str,
) -> Result<(), RpcError> {
    tx.execute(
        "INSERT INTO config_image_observation \
         (organization_id, tag, digest, checked_at, changed_at) VALUES (?1, ?2, ?3, ?4, ?4) \
         ON CONFLICT (organization_id, tag) DO UPDATE SET \
         changed_at = CASE WHEN config_image_observation.digest = excluded.digest \
         THEN config_image_observation.changed_at ELSE excluded.checked_at END, \
         digest = excluded.digest, checked_at = excluded.checked_at",
        &[organization.into(), tag.into(), digest.into(), now().into()],
    )
    .map(drop)
}

/// Keep each of `observed`, a tag and the digest Cloud read for it, for `organization`.
///
/// # Errors
/// Returns `invalid_argument` for a digest that names no content, or a storage error.
pub(crate) fn observe_all(
    tx: &mut dyn Tx,
    organization: &str,
    observed: &BTreeMap<String, String>,
) -> Result<(), RpcError> {
    for (tag, digest) in observed {
        if ployz_core::ImageDigest::parse(digest.as_str()).is_err() {
            return Err(crate::error::invalid(
                format!("{digest} isn't a digest of {tag}"),
                serde_json::json!({ "tag": tag }),
            ));
        }
        observe(tx, organization, tag, digest)?;
    }
    Ok(())
}

pub(crate) fn images(
    tx: &mut dyn Tx,
    who: &crate::Actor,
    query: &ImagesQuery,
) -> Result<ImagesView, RpcError> {
    let environment = crate::scope::environment(tx, who, &query.environment)?;
    let id = &environment.summary.id;
    let Some(saved) = crate::review::latest_saved(tx, id)? else {
        return Ok(ImagesView { images: Vec::new() });
    };
    let mut images = Vec::new();
    for service in &saved.intent.services {
        let ServiceSource::Image { image, .. } = &service.config.source else {
            continue;
        };
        if crate::registry::uses_login(service)
            || ployz_core::authority::deploy::content_addressed(image)
            || ployz_core::registry_image(image).is_err()
        {
            continue;
        }
        let name = crate::scope::service_name(service)?;
        let running = crate::deployment::versions::applied_pin(
            tx,
            id.as_str(),
            (service.id.as_str(), &name),
        )?
        .filter(|pin| pin.tag == *image)
        .and_then(|pin| {
            pin.image
                .rsplit_once('@')
                .map(|(_, digest)| digest.to_owned())
        });
        let latest = observation(tx, who.organization.as_str(), image)?;
        images.push(ImageFreshness {
            service: name,
            tag: image.clone(),
            running,
            stale: latest
                .as_ref()
                .is_none_or(|latest| now() - latest.checked_at > STALE_AFTER),
            latest,
        });
    }
    Ok(ImagesView { images })
}

fn observation(
    tx: &mut dyn Tx,
    organization: &str,
    tag: &str,
) -> Result<Option<ImageObservation>, RpcError> {
    let rows = tx.query(
        "SELECT digest, checked_at, changed_at FROM config_image_observation \
         WHERE organization_id = ?1 AND tag = ?2",
        &[organization.into(), tag.into()],
    )?;
    rows.first()
        .map(|row| {
            Ok(ImageObservation {
                digest: row.text(0)?.to_owned(),
                checked_at: row.int(1)?,
                changed_at: row.int(2)?,
            })
        })
        .transpose()
}
