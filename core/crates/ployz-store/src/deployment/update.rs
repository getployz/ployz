use std::collections::BTreeMap;

use ployz_core::config::{SavedEnvironmentIntent, ServiceSource, ServiceUpdate};
use ployz_core::{RpcError, ServiceName};

use crate::TagPin;
use crate::id::{CommitSha, EnvironmentId};
use crate::storage::Tx;

/// What the updates a person picked make a Deploy run: each image Service's tag pinned
/// to its picked digest, by runtime name, and each Git Service's picked commit, by name.
#[derive(Default)]
pub(crate) struct Picked {
    pub(crate) pins: BTreeMap<ServiceName, TagPin>,
    pub(crate) at: BTreeMap<ServiceName, CommitSha>,
}

/// The updates of `intent`'s Services that `ships` names. An update counts only while
/// the Service still runs what it was picked over, or already runs it, and while
/// Auto-update or Auto-deploy doesn't move the Service itself.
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
                if counts(update, running.as_deref()) {
                    let repository = ployz_core::image_repository(image);
                    picked.pins.insert(
                        name.clone(),
                        TagPin {
                            tag: image.clone(),
                            image: format!("{repository}@{}", update.to),
                        },
                    );
                }
            }
            ServiceSource::Git { .. } => {
                let running = super::pick::running(tx, environment, service)?;
                if counts(update, running.as_ref().map(CommitSha::as_str))
                    && let (Ok(slug), Ok(commit)) = (
                        ServiceName::parse(service.slug.as_str()),
                        CommitSha::parse(update.to.as_str()),
                    )
                {
                    picked.at.insert(slug, commit);
                }
            }
            ServiceSource::Empty { .. } | ServiceSource::ImageFrom { .. } => {}
        }
    }
    Ok(picked)
}

fn counts(update: &ServiceUpdate, running: Option<&str>) -> bool {
    running == Some(update.to.as_str()) || running == update.from.as_deref()
}
