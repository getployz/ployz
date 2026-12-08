use std::collections::BTreeMap;

use clap::ArgMatches;
use ployz_core::authority::{Grant, GrantVolume, KeyChange, KeyPlaces, NamedVolume};
use ployz_core::{DeviceCode, DockerVolumeName, ServiceName, VolumeOrigin};
use ployz_store::VolumeListing;

use super::members::{Bundle, Member, Roster};
use super::wanted::Wanted;
use super::{Error, edits, own_signing};
use crate::handlers::{route, runtime};
use crate::ui;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::handlers) struct Replaced {
    pub(in crate::handlers) service: ServiceName,
    pub(in crate::handlers) from: Vec<GrantVolume>,
    pub(in crate::handlers) to: GrantVolume,
    pub(in crate::handlers) from_name: String,
    pub(in crate::handlers) to_name: String,
}

impl Replaced {
    fn line(&self, code: DeviceCode) -> String {
        NamedVolume {
            service: self.service.clone(),
            volume: self.to_name.clone(),
        }
        .scope_line(code)
    }
}

pub(in crate::handlers) fn lineage(
    listed: &[VolumeListing],
    service: &ServiceName,
    replaced: GrantVolume,
) -> Vec<GrantVolume> {
    let mut lineage = Vec::new();
    let mut next = Some(replaced);
    while let Some(volume) = next.take() {
        if lineage.contains(&volume) {
            break;
        }
        next = replaced_by(listed, service, &volume.name);
        let adopted = listed
            .iter()
            .filter_map(|listing| listing.restore.as_ref())
            .find(|restore| restore.source.as_ref() == Some(&volume.name))
            .and_then(|restore| restore.source_birth.as_ref())
            .is_some_and(|birth| birth.adopts.is_some());
        let before_birth = GrantVolume {
            origin: VolumeOrigin::legacy(&volume.name),
            name: volume.name.clone(),
        };
        lineage.push(volume);
        if adopted {
            lineage.push(before_birth);
        }
    }
    lineage
}

fn replaced_by(
    listed: &[VolumeListing],
    service: &ServiceName,
    volume: &DockerVolumeName,
) -> Option<GrantVolume> {
    let restore = listed
        .iter()
        .filter_map(|listing| listing.restore.as_ref())
        .find(|restore| restore.took_over_mounts && restore.into.as_ref() == Some(volume))?;
    let source = restore.source.as_ref()?;
    let elsewhere = |listing: &VolumeListing| {
        Some(&listing.volume.name) == restore.from.as_ref()
            && listing.mounts.iter().any(|mount| mount.service != *service)
    };
    if listed.iter().any(elsewhere) {
        return None;
    }
    Some(GrantVolume {
        origin: VolumeOrigin::expected(restore.source_birth.as_ref(), source).ok()?,
        name: source.clone(),
    })
}

fn serves(grant: &Grant, service: &ServiceName) -> bool {
    let KeyPlaces::Only(places) = &grant.scope.places else {
        return false;
    };
    places.iter().any(|place| {
        place
            .service
            .as_ref()
            .is_none_or(|placed| placed.name == *service)
    })
}

#[derive(Debug, PartialEq)]
struct Swap<'a> {
    grant: &'a Grant,
    volumes: Vec<GrantVolume>,
    replaced: Vec<&'a Replaced>,
}

fn swaps<'a>(grants: &[&'a Grant], replaced: &'a [Replaced]) -> Vec<Swap<'a>> {
    grants
        .iter()
        .filter_map(|grant| {
            let mut hit = Vec::new();
            let mut volumes: Vec<GrantVolume> = Vec::new();
            for held in &grant.volumes {
                let next =
                    match replaced
                        .iter()
                        .find(|replaced| match replaced.from.split_first() {
                            Some((last, _)) if last == held => true,
                            Some((_, earlier)) => {
                                earlier.contains(held) && serves(grant, &replaced.service)
                            }
                            None => false,
                        }) {
                        Some(replaced) => {
                            hit.push(replaced);
                            &replaced.to
                        }
                        None => held,
                    };
                if !volumes.contains(next) {
                    volumes.push(next.clone());
                }
            }
            (!hit.is_empty()).then_some(Swap {
                grant,
                volumes,
                replaced: hit,
            })
        })
        .collect()
}

#[derive(Debug, Default, PartialEq)]
struct Repoint<'a> {
    changes: Vec<KeyChange>,
    replaced: Vec<&'a Replaced>,
}

fn repoints<'a>(
    members: &'a [Member],
    replaced: &'a [Replaced],
) -> BTreeMap<DeviceCode, Repoint<'a>> {
    let mut repoints: BTreeMap<DeviceCode, Repoint<'a>> = BTreeMap::new();
    for member in members {
        let grants: Vec<&Grant> = member.trusted.grants().map(|held| &held.grant).collect();
        for swap in swaps(&grants, replaced) {
            let wanted = Wanted {
                scope: swap.grant.scope.clone(),
                volumes: swap.volumes,
                name: swap.grant.name.clone(),
                shown: Vec::new(),
            };
            let repoint = repoints.entry(swap.grant.key.code()).or_default();
            repoint.changes.extend(edits(
                swap.grant.kind,
                swap.grant.key,
                &wanted,
                &[(member, Some(swap.grant))],
            ));
            for hit in swap.replaced {
                if !repoint.replaced.contains(&hit) {
                    repoint.replaced.push(hit);
                }
            }
        }
    }
    repoints
}

pub(in crate::handlers) fn repoint(leaf: &ArgMatches, replaced: &[Replaced]) {
    if replaced.is_empty() {
        return;
    }
    if let Err(error) = moved(leaf, replaced) {
        ui::warn(format!(
            "Couldn't check which CI or agent keys mount {}: {}. Run ployz key ls, and ployz key scope CODE --add-volume SERVICE/VOLUME for each that does.",
            names(replaced),
            error.report().message
        ));
    }
}

fn names(replaced: &[Replaced]) -> String {
    replaced
        .iter()
        .map(|replaced| replaced.from_name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn moved(leaf: &ArgMatches, replaced: &[Replaced]) -> Result<(), Error> {
    let runtime = runtime()?;
    let context = leaf
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let mut client = runtime.block_on(route::connect_full(leaf, context))?;
    let roster = runtime.block_on(Roster::read(&mut client))?;
    let repoints = repoints(&roster.members, replaced);
    if repoints.is_empty() {
        return Ok(());
    }
    let signing = own_signing(leaf);
    let send =
        |signing: &crate::device::DeviceSigning, changes: Vec<KeyChange>| -> Result<bool, Error> {
            let bundle = Bundle::sign(signing, roster.cluster()?, changes)?;
            let (_, gaps) = runtime.block_on(bundle.send(&client, &roster.reach));
            Ok(gaps.is_complete() && roster.gaps.is_complete())
        };
    for (code, repoint) in repoints {
        let sent = match &signing {
            Err(error) => Err(error.report().message),
            Ok(signing) => send(signing, repoint.changes).map_err(|error| error.report().message),
        };
        for replaced in repoint.replaced {
            let (from, to) = (&replaced.from_name, &replaced.to_name);
            match &sent {
                Ok(true) => ui::note(format_args!(
                    "Key {} now mounts {to} in place of {from}.",
                    code
                )),
                Ok(false) => ui::warn(format!(
                    "Not every server took key {}'s move from {from} to {to}. Run {}.",
                    code,
                    replaced.line(code)
                )),
                Err(error) => ui::warn(format!(
                    "Key {} still mounts {from}, not {to}: {error}. Run {}.",
                    code,
                    replaced.line(code)
                )),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "repoint_tests.rs"]
mod tests;
