//! Moving a CI or agent key's Volume grant onto the Volume an operation put in a Volume's
//! place, signed by this computer's Device in the command that did it.

use clap::ArgMatches;
use ployz_core::authority::{Grant, GrantVolume, NamedVolume};
use ployz_core::{DeviceCode, DockerVolumeName, ServiceName};

use super::members::{Bundle, Roster};
use super::wanted::Wanted;
use super::{Error, edits, newest_grant, own_signing};
use crate::handlers::{route, runtime};
use crate::ui;

/// A Volume one operation replaced for `service`, and the Volume it put in its place.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::handlers) struct Replaced {
    pub(in crate::handlers) service: ServiceName,
    pub(in crate::handlers) from: DockerVolumeName,
    pub(in crate::handlers) to: GrantVolume,
    /// Each Volume's name as `ployz volume ls` shows it.
    pub(in crate::handlers) names: (String, String),
}

impl Replaced {
    fn line(&self, code: DeviceCode) -> String {
        NamedVolume {
            service: self.service.clone(),
            volume: self.names.1.clone(),
        }
        .scope_line(code)
    }
}

/// One key whose grant names a replaced Volume: the Volumes it holds after the swap, and
/// each swap.
#[derive(Debug, PartialEq)]
struct Swap<'a> {
    code: DeviceCode,
    volumes: Vec<GrantVolume>,
    replaced: Vec<&'a Replaced>,
}

/// Each grant naming a Volume of `replaced`, with that entry swapped for the Volume put in
/// its place and every other entry kept. A grant naming none is left out.
fn swaps<'a>(grants: &[&Grant], replaced: &'a [Replaced]) -> Vec<Swap<'a>> {
    grants
        .iter()
        .filter_map(|grant| {
            let mut hit = Vec::new();
            let mut volumes: Vec<GrantVolume> = Vec::new();
            for held in &grant.volumes {
                let next = match replaced.iter().find(|replaced| replaced.from == held.name) {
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
            (!hit.is_empty()).then(|| Swap {
                code: grant.key.code(),
                volumes,
                replaced: hit,
            })
        })
        .collect()
}

/// Move every key whose grant names a Volume of `replaced` onto the Volume put in its
/// place, and say so for each. A key this can't move is named with the command that lets
/// it. Nothing here fails the operation that replaced the Volumes.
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
        .map(|replaced| replaced.names.0.as_str())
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
    let mut codes: Vec<DeviceCode> = roster
        .members
        .iter()
        .flat_map(|member| member.trusted.grants().map(|held| held.grant.key.code()))
        .collect();
    codes.sort_unstable();
    codes.dedup();
    let grants = codes
        .iter()
        .map(|code| newest_grant(&roster.members, *code))
        .collect::<Result<Vec<_>, _>>()?;
    let swaps = swaps(&grants, replaced);
    if swaps.is_empty() {
        return Ok(());
    }
    let signing = own_signing(leaf);
    for swap in swaps {
        let grant = grants
            .iter()
            .find(|grant| grant.key.code() == swap.code)
            .expect("a swap is of a grant read");
        let send = |signing: &crate::device::DeviceSigning| -> Result<bool, Error> {
            let wanted = Wanted {
                scope: grant.scope.clone(),
                volumes: swap.volumes.clone(),
                name: grant.name.clone(),
                shown: Vec::new(),
            };
            let held: Vec<_> = roster
                .members
                .iter()
                .map(|member| (member, member.grant(swap.code).map(|held| &held.grant)))
                .collect();
            let changes = edits(grant.kind, grant.key, &wanted, &held);
            let bundle = Bundle::sign(signing, roster.cluster()?, changes)?;
            let (_, gaps) = runtime.block_on(bundle.send(&client, &roster.reach));
            Ok(gaps.is_complete() && roster.gaps.is_complete())
        };
        let sent = match &signing {
            Err(error) => Err(error.report().message),
            Ok(signing) => send(signing).map_err(|error| error.report().message),
        };
        for replaced in &swap.replaced {
            let (from, to) = (&replaced.names.0, &replaced.names.1);
            match &sent {
                Ok(true) => ui::note(format_args!(
                    "Key {} now mounts {to} in place of {from}.",
                    swap.code
                )),
                Ok(false) => ui::warn(format!(
                    "Not every server took key {}'s move from {from} to {to}. Run {}.",
                    swap.code,
                    replaced.line(swap.code)
                )),
                Err(error) => ui::warn(format!(
                    "Key {} still mounts {from}, not {to}: {error}. Run {}.",
                    swap.code,
                    replaced.line(swap.code)
                )),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "repoint_tests.rs"]
mod tests;
