use std::collections::BTreeMap;

use ployz_core::config::{SavedEnvironmentIntent, ServiceSource, ServiceUpdate};
use ployz_core::{RpcError, ServiceName};

use crate::TagPin;
use crate::id::{CommitSha, EnvironmentId};
use crate::storage::Tx;

#[derive(Default)]
pub(crate) struct Picked {
    pub(crate) pins_by_runtime_name: BTreeMap<ServiceName, TagPin>,
    pub(crate) commits_by_slug: BTreeMap<ServiceName, CommitSha>,
    pub(crate) commits_by_runtime_name: BTreeMap<ServiceName, CommitSha>,
}

pub(crate) fn picked(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
    ships: impl Fn(&ServiceName) -> bool,
) -> Result<Picked, RpcError> {
    let mut picked = Picked::default();
    for service in &intent.services {
        let Some(update) = &service.config.update else {
            continue;
        };
        let name = &service.config.private_dns;
        if !ships(name)
            || crate::policy::load(tx, environment, &service.id)?.follows(&service.config.source)
        {
            continue;
        }
        match &service.config.source {
            ServiceSource::Image { image, .. } => {
                let running = super::versions::applied_pin(
                    tx,
                    environment.as_str(),
                    (service.id.as_str(), name),
                )?
                .filter(|pin| pin.tag == *image)
                .and_then(|pin| {
                    pin.image
                        .rsplit_once('@')
                        .map(|(_, digest)| digest.to_owned())
                });
                if still_applies(update, running.as_deref()) {
                    picked.pins_by_runtime_name.insert(
                        name.clone(),
                        TagPin {
                            tag: image.clone(),
                            image: format!("{image}@{}", update.to),
                        },
                    );
                }
            }
            ServiceSource::Git { .. } => {
                let running = super::pick::running(tx, environment, service)?;
                if still_applies(update, running.as_ref().map(CommitSha::as_str))
                    && let (Ok(slug), Ok(commit)) = (
                        ServiceName::parse(service.slug.as_str()),
                        CommitSha::parse(update.to.as_str()),
                    )
                {
                    picked
                        .commits_by_runtime_name
                        .insert(name.clone(), commit.clone());
                    picked.commits_by_slug.insert(slug, commit);
                }
            }
            ServiceSource::Empty { .. } | ServiceSource::ImageFrom { .. } => {}
        }
    }
    Ok(picked)
}

fn still_applies(update: &ServiceUpdate, running: Option<&str>) -> bool {
    update.from.is_none()
        || running == Some(update.to.as_str())
        || running == update.from.as_deref()
}
