use clap::ArgMatches;
use ployz_core::authority::{Grant, GrantVolume, NamedVolume};
use ployz_core::{DeviceCode, DockerVolumeName, ServiceName};

use super::members::{Bundle, Roster};
use super::wanted::Wanted;
use super::{Error, edits, newest_grant, own_signing};
use crate::handlers::{route, runtime};
use crate::ui;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::handlers) struct Replaced {
    pub(in crate::handlers) service: ServiceName,
    pub(in crate::handlers) from: DockerVolumeName,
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
            (!hit.is_empty()).then_some(Swap {
                grant,
                volumes,
                replaced: hit,
            })
        })
        .collect()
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
        let (grant, code) = (swap.grant, swap.grant.key.code());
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
                .map(|member| (member, member.grant(code).map(|held| &held.grant)))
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
