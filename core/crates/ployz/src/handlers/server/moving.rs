//! The yes `server set` asks before a region change takes Services off the Server.

use std::collections::BTreeSet;

use clap::ArgMatches;
use ployz_core::{ContainerKind, MachineLabelKey, MachineTarget, MachineUpdate, Region};
use ployz_store::{NamespacesQuery, OwnedNamespace, RegionMove, Seat};

use crate::cli::Rerun;
use crate::connect::Client;
use crate::handlers::{Error, route, store};

/// The region `update` puts the Server in: the default one when it takes the label away.
pub(super) fn region_to(update: &MachineUpdate) -> Option<Region> {
    let key = MachineLabelKey::parse(Region::LABEL).expect("region is a label key");
    update
        .label_changes
        .get(&key)
        .map(|value| Region::labelled(value.as_ref().map(|value| value.as_str())))
}

/// The Namespaces the signed-in Organization's Environments own. Without Cloud there are no
/// Environments, so nothing a region change could move; nor has a Cluster `--context` or
/// `--connect` names any of that Organization's.
pub(super) fn owned(root: &ArgMatches) -> Result<Vec<OwnedNamespace>, Error> {
    let Some(store) = store::reachable(root)? else {
        return Ok(Vec::new());
    };
    if matches!(store.backend(), store::Backend::Cloud(..))
        && route::names_cluster(crate::handlers::leaf_matches(root))
    {
        return Ok(Vec::new());
    }
    Ok(store.read(&NamespacesQuery {})?.namespaces)
}

/// Ask before moving the Server `selector` names to `to` when that takes Services off it.
pub(super) async fn confirm(
    client: &mut Client,
    root: &ArgMatches,
    selector: &MachineTarget,
    to: &Region,
    owned: &[OwnedNamespace],
) -> Result<(), Error> {
    let machines = client.machines().await?;
    let target = crate::cluster::visible_machine(selector, &machines)?
        .machine
        .clone();
    let live = client.observe_services(&machines).await?;
    let answered: BTreeSet<_> = live
        .containers
        .successes
        .iter()
        .map(|success| success.machine_id)
        .collect();
    let mut services: Vec<_> = live
        .containers
        .successes
        .iter()
        .flat_map(|success| &success.value)
        .filter(|container| {
            container.machine_id == target.id && container.kind == ContainerKind::ServiceContainer
        })
        .map(|container| (&container.namespace, container.service_name()))
        .collect();
    services.sort();
    services.dedup();
    let seats: Vec<Seat<'_>> = machines
        .iter()
        .map(|observed| Seat {
            id: observed.machine.id,
            name: observed.machine.name.as_str(),
            region: Region::of(&observed.machine),
            takes_services: observed.machine.accepts_services
                && answered.contains(&observed.machine.id),
        })
        .collect();
    let planned = RegionMove::plan(target.id, to, services, owned, &seats);
    if planned.is_empty() {
        return Ok(());
    }
    let lines = planned.lines();
    if crate::yes::said(crate::handlers::leaf_matches(root)) {
        for line in &lines {
            crate::ui::note(line);
        }
    }
    crate::yes::ask(
        crate::handlers::leaf_matches(root),
        &lines,
        &format!("Move Server {} to region {to}?", target.name),
        "Nothing changed.",
        Rerun::again(root),
    )?;
    Ok(())
}
