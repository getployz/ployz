//! What moving a Server to another region takes off it on the next Deploy, by the rules the
//! dashboard's confirm uses (`dashboard/src/modules/machines/server-move.ts`).

use std::fmt;

use ployz_core::{MachineId, Namespace, Region, ServiceName};
use serde::Serialize;

use crate::OwnedNamespace;

/// One Server as a region change sees it.
pub struct Seat<'a> {
    pub id: MachineId,
    pub name: &'a str,
    pub region: Region,
    /// It accepts Services and a Deploy reaches it, so the planner may place on it.
    pub takes_services: bool,
}

/// A Service on the Server, the Environment that owns it and where it runs.
struct Placed<'a> {
    service: &'a ServiceName,
    environment: String,
    runs: Runs,
}

enum Runs {
    /// No Environment owns it, so a region change never moves it.
    Unowned,
    /// Its Environment's Working State couldn't be read, so where it runs next is unknown.
    Unread,
    /// The region its Environment names.
    In(Region),
    /// The regions it counts replicas in, whatever its Environment names. A Server in one of
    /// them holds that region's replica.
    PerRegion(Vec<Region>),
}

/// A Service the change takes off the Server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Leaving {
    pub service: ServiceName,
    /// `project/environment`.
    pub environment: String,
    #[serde(flatten)]
    pub next: NextDeploy,
}

/// What the next Deploy does with a [`Leaving`] Service.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "next", rename_all = "snake_case")]
pub enum NextDeploy {
    /// It moves to the Servers `to`, in the `regions` it must keep running in.
    Moves {
        to: Vec<String>,
        regions: Vec<Region>,
    },
    /// It keeps running where it is until each of `regions` has a Server that takes it.
    Waits { regions: Vec<Region> },
}

/// What a region change takes off one Server.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct RegionMove {
    pub leaving: Vec<Leaving>,
    /// The Environments with Services there whose Working State couldn't be read: what
    /// leaves from them isn't known.
    pub unread: Vec<String>,
}

impl RegionMove {
    /// What moving Server `server` to region `to` takes off it, given the Services running
    /// there by Namespace, the Store's owned Namespaces and every Server.
    #[must_use]
    pub fn plan<'a>(
        server: MachineId,
        to: &Region,
        services: impl IntoIterator<Item = (&'a Namespace, &'a ServiceName)>,
        owned: &[OwnedNamespace],
        seats: &[Seat<'_>],
    ) -> Self {
        let placed = placed(services, owned);
        let mut unread: Vec<String> = placed
            .iter()
            .filter(|item| matches!(item.runs, Runs::Unread))
            .map(|item| item.environment.clone())
            .collect();
        unread.sort();
        unread.dedup();
        Self {
            leaving: leaving(server, to, &placed, seats),
            unread,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.leaving.is_empty() && self.unread.is_empty()
    }

    /// One line per Service that leaves, then one naming the Environments left unread.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.leaving.iter().map(ToString::to_string).collect();
        if !self.unread.is_empty() {
            lines.push(format!(
                "Couldn't read {}, so what leaves from there isn't shown.",
                self.unread.join(", ")
            ));
        }
        lines
    }
}

impl fmt::Display for Leaving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}) ", self.service, self.environment)?;
        let regions = |regions: &[Region]| {
            regions
                .iter()
                .map(Region::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match &self.next {
            NextDeploy::Moves { to, regions: kept } => match to.as_slice() {
                [only] => write!(f, "moves to {only}"),
                _ => write!(f, "moves to {} servers in {}", to.len(), regions(kept)),
            },
            NextDeploy::Waits { regions: empty } => {
                write!(f, "waits for a server in {}", regions(empty))
            }
        }
    }
}

fn placed<'a>(
    services: impl IntoIterator<Item = (&'a Namespace, &'a ServiceName)>,
    owned: &[OwnedNamespace],
) -> Vec<Placed<'a>> {
    services
        .into_iter()
        .map(|(namespace, service)| {
            let Some(owner) = owned.iter().find(|each| &each.namespace == namespace) else {
                return Placed {
                    service,
                    environment: namespace.to_string(),
                    runs: Runs::Unowned,
                };
            };
            let runs = match owner.replica_regions.get(service) {
                Some(regions) => Runs::PerRegion(regions.clone()),
                None if owner.unread => Runs::Unread,
                None => Runs::In(owner.region.clone().unwrap_or_default()),
            };
            Placed {
                service,
                environment: format!("{}/{}", owner.project, owner.environment),
                runs,
            }
        })
        .collect()
}

/// A Service that runs in one region leaves when `to` isn't it. One that counts replicas by
/// region leaves too when the Server holds the replica of the region it is in now, which it
/// stops doing once `to` is another, though `to` is counted as well. A Deploy places a Service
/// only when each of its regions has a Server that takes Services, this Server counting in
/// `to`: then it moves to the other such Servers, else it waits.
fn leaving(
    server: MachineId,
    to: &Region,
    placed: &[Placed<'_>],
    seats: &[Seat<'_>],
) -> Vec<Leaving> {
    let from = seats
        .iter()
        .find(|seat| seat.id == server)
        .map(|seat| &seat.region);
    let after: Vec<(MachineId, &str, &Region)> = seats
        .iter()
        .filter(|seat| seat.takes_services)
        .map(|seat| {
            let region = if seat.id == server { to } else { &seat.region };
            (seat.id, seat.name, region)
        })
        .collect();
    placed
        .iter()
        .filter_map(|item| {
            let (regions, per_region) = match &item.runs {
                Runs::Unowned | Runs::Unread => return None,
                Runs::In(region) => (std::slice::from_ref(region), false),
                Runs::PerRegion(regions) => (regions.as_slice(), true),
            };
            let held = from.filter(|from| per_region && regions.contains(from) && *from != to);
            if held.is_none() && regions.contains(to) {
                return None;
            }
            let empty: Vec<Region> = regions
                .iter()
                .filter(|region| !after.iter().any(|(_, _, there)| there == region))
                .cloned()
                .collect();
            let next = if empty.is_empty() {
                let kept: Vec<Region> = match held {
                    Some(held) => vec![held.clone()],
                    None => regions.to_vec(),
                };
                let mut there: Vec<String> = after
                    .iter()
                    .filter(|(id, _, region)| *id != server && kept.contains(region))
                    .map(|(_, name, _)| (*name).to_owned())
                    .collect();
                there.sort();
                NextDeploy::Moves {
                    to: there,
                    regions: kept,
                }
            } else {
                NextDeploy::Waits { regions: empty }
            };
            Some(Leaving {
                service: item.service.clone(),
                environment: item.environment.clone(),
                next,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "region_move_tests.rs"]
mod tests;
