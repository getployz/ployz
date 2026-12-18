use std::collections::BTreeMap;

use ployz_core::authority::deploy::content_addressed;
use ployz_core::config::{SavedServiceIntent, ServiceSource};
use ployz_core::{RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::automation::{AutoDeployed, Automated, Skipped};
use crate::deployment::{self, TagPin};
use crate::id::EnvironmentId;
use crate::storage::Tx;
use crate::{Actor, OrganizationId, Trusted, error, scope};

const ROUND_SECS: i64 = 5 * 60;

/// The digest Cloud found for a followed tag just now, or that the lookup failed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TagObserved {
    /// The whole image reference with its tag, as Saved.
    pub tag: String,
    /// `tag@sha256:…`, or none when the registry couldn't be read.
    #[serde(default)]
    pub image: Option<String>,
}

pub(crate) fn due(
    tx: &mut dyn Tx,
    organization: &OrganizationId,
    now: i64,
) -> Result<Vec<String>, RpcError> {
    let mut due = Vec::new();
    for environment in environments(tx, organization)? {
        let Some(saved) = crate::review::latest_saved(tx, &environment)? else {
            continue;
        };
        for service in &saved.intent.services {
            let Some(tag) = followed_tag(tx, &environment, service)? else {
                continue;
            };
            if !due.contains(&tag)
                && crate::image_freshness::observation(tx, organization.as_str(), &tag)?
                    .is_none_or(|seen| now - seen.checked_at >= ROUND_SECS / 2)
            {
                due.push(tag);
            }
        }
    }
    due.sort();
    Ok(due)
}

pub(crate) fn observed(
    tx: &mut dyn Tx,
    who: &Actor,
    event: &TagObserved,
    trusted: &Trusted,
) -> Result<Automated, RpcError> {
    let organization = &who.organization;
    let Some(image) = &event.image else {
        return Ok(Automated::default());
    };
    let digest = image
        .strip_prefix(event.tag.as_str())
        .and_then(|rest| rest.strip_prefix('@'));
    let Some(digest) = digest.filter(|_| content_addressed(image)) else {
        return Err(error::invalid(
            "A followed tag's image names the tag pinned by digest, as name:tag@sha256:…",
            json!({ "tag": event.tag, "image": image }),
        ));
    };
    crate::image_freshness::observe(tx, organization.as_str(), &event.tag, digest)?;
    let pin = TagPin {
        tag: event.tag.clone(),
        image: image.clone(),
    };
    let environments = environments(tx, organization)?;
    scope::lock_all(tx, environments.iter().cloned())?;
    let mut automated = Automated::default();
    for environment in environments {
        let given = delivered(tx, &environment, &event.tag)?;
        if given.as_ref() == Some(image) {
            continue;
        }
        let deployed = match given {
            Some(_) => {
                crate::storage::attempt(tx, |tx| follow(tx, who, &environment, &pin, trusted))
            }
            None => Ok(None),
        };
        match deployed {
            Ok(deployment) => {
                deliver(tx, &environment, &pin)?;
                if let Some(deployment) = deployment {
                    automated.admitted.push(AutoDeployed {
                        environment: environment.clone(),
                        deployment,
                    });
                }
            }
            Err(error) if error::skippable(&error) => automated.skipped.push(Skipped {
                environment,
                reason: error.message,
            }),
            Err(error) => return Err(error),
        }
    }
    Ok(automated)
}

fn follow(
    tx: &mut dyn Tx,
    who: &Actor,
    id: &EnvironmentId,
    pin: &TagPin,
    trusted: &Trusted,
) -> Result<Option<deployment::DeploymentSummary>, RpcError> {
    let environment = scope::lock_id(tx, who, id)?;
    let removing = deployment::latest_removal(tx, id)?.is_some_and(|removal| {
        !matches!(
            removal.status,
            deployment::DeploymentStatus::Failed | deployment::DeploymentStatus::Cancelled
        )
    });
    if removing || crate::removal::mark::naming(tx, id)?.is_some() {
        return Ok(None);
    }
    let Some(saved) = crate::review::latest_saved(tx, id)? else {
        return Ok(None);
    };
    let mut followers = Vec::new();
    for service in &saved.intent.services {
        if followed_tag(tx, id, service)?.as_deref() == Some(pin.tag.as_str()) {
            followers.push((
                scope::service_name(service)?,
                service.config.private_dns.clone(),
            ));
        }
    }
    if followers.is_empty() || trusted.runnable().is_err() {
        return Ok(None);
    }
    let namespace = deployment::namespace(tx, who, &environment.summary)?;
    let target = crate::deployment::query::saved_target(
        tx,
        who,
        trusted,
        (&environment, &saved.intent),
        &[],
    )?;
    let rules = crate::auto_rule::kept(tx, id)?;
    let approved = crate::auto_rule::approved_by(&rules, &namespace, &saved.intent, &target);
    let mut names: Vec<ServiceName> = Vec::new();
    let mut pins: BTreeMap<ServiceName, TagPin> = BTreeMap::new();
    for (name, runtime) in followers {
        if target.iter().any(|spec| spec.name == runtime) && approved.contains(&runtime) {
            names.push(name);
            pins.insert(runtime, pin.clone());
        }
    }
    if names.is_empty() {
        return Ok(None);
    }
    let queued = tx.query(
        &format!(
            "SELECT number FROM config_deployment WHERE environment_id = ?1 AND status = '{}'",
            deployment::QUEUED
        ),
        &[id.as_str().into()],
    )?;
    if let Some(row) = queued.first() {
        let number: u64 = row.number(0, "number")?;
        return Err(error::conflict(
            format!("{} waits for Deployment #{number} to start", pin.tag),
            json!({ "tag": pin.tag, "deployment": number }),
        ));
    }
    let cluster_domain = deployment::cluster_domain(tx, id)?;
    let fresh = crate::id::DeploymentId::fresh();
    let summary = crate::automation::auto_admit(
        tx,
        who,
        (&environment, &saved),
        (&names, &[], false),
        (cluster_domain.as_ref(), &BTreeMap::new(), None),
        deployment::Admission::Beside(&fresh),
        trusted,
    )?;
    let head = deployment::head(tx, &environment)?;
    let landing = deployment::Landing::of(&head);
    for service in &saved.intent.services {
        let name = scope::service_name(service)?;
        if summary.ships.contains(&name)
            && !names.contains(&name)
            && deployment::changed(&saved.intent, &landing, service)
        {
            return Err(error::conflict(
                format!(
                    "{name} has changes waiting to deploy, so {} waits for them",
                    pin.tag
                ),
                json!({ "service": name, "tag": pin.tag }),
            ));
        }
    }
    deployment::versions::freeze(tx, &summary.id, &pins, (&target, &namespace))?;
    Ok(Some(summary))
}

pub(crate) fn followed_tag(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    service: &SavedServiceIntent,
) -> Result<Option<String>, RpcError> {
    let Some(image) = followable_image(service) else {
        return Ok(None);
    };
    let policy = crate::policy::load(tx, environment, &service.id)?;
    Ok(policy.follows(&service.config.source).then_some(image))
}

pub(crate) fn followed_tag_with_policy(
    service: &SavedServiceIntent,
    policy: &crate::policy::Policy,
) -> Option<String> {
    let image = followable_image(service)?;
    policy.follows(&service.config.source).then_some(image)
}

fn followable_image(service: &SavedServiceIntent) -> Option<String> {
    let ServiceSource::Image { image, .. } = &service.config.source else {
        return None;
    };
    if content_addressed(image)
        || ployz_core::is_built_image(image)
        || crate::registry::uses_login(service)
        || ployz_core::registry_image(image).is_err()
    {
        return None;
    }
    Some(image.clone())
}

fn delivered(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    tag: &str,
) -> Result<Option<String>, RpcError> {
    let rows = tx.query(
        "SELECT digest FROM config_tag_delivery WHERE environment_id = ?1 AND tag = ?2",
        &[environment.as_str().into(), tag.into()],
    )?;
    rows.first()
        .map(|row| Ok(row.text(0)?.to_owned()))
        .transpose()
}

fn deliver(tx: &mut dyn Tx, environment: &EnvironmentId, pin: &TagPin) -> Result<(), RpcError> {
    tx.execute(
        "INSERT INTO config_tag_delivery (environment_id, tag, digest) VALUES (?1, ?2, ?3) \
         ON CONFLICT (environment_id, tag) DO UPDATE SET digest = excluded.digest",
        &[
            environment.as_str().into(),
            pin.tag.as_str().into(),
            pin.image.as_str().into(),
        ],
    )?;
    Ok(())
}

fn environments(
    tx: &mut dyn Tx,
    organization: &OrganizationId,
) -> Result<Vec<EnvironmentId>, RpcError> {
    tx.query(
        "SELECT id FROM config_environment WHERE organization_id = ?1 ORDER BY id",
        &[organization.as_str().into()],
    )?
    .iter()
    .map(|row| row.parse::<EnvironmentId>(0, "Environment ID"))
    .collect()
}
