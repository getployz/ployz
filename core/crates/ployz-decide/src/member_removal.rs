//! Permanent membership restrictions in one Machine's record.

use ployz_core::{MachineId, RemovedMember, WireGuardPublicKey, authority::Member};
use std::collections::{BTreeMap, BTreeSet};

#[must_use]
pub fn removes_member(
    removed: &[RemovedMember],
    id: MachineId,
    public_key: Option<WireGuardPublicKey>,
) -> bool {
    removed.iter().any(|member| {
        member.id == id || public_key.is_some_and(|key| member.public_key == Some(key))
    })
}

/// After verifying the approval and witness, check the issuer against this
/// observer's current directory. Project conflicts with `standings` after admission.
#[must_use]
pub fn permits_grant(
    issuer: &Member,
    candidate: &Member,
    active: &[Member],
    removed: &[RemovedMember],
) -> bool {
    issuer.id != candidate.id
        && active.contains(issuer)
        && !removes_member(removed, issuer.id, Some(issuer.public_key))
        && !removes_member(removed, candidate.id, Some(candidate.public_key))
}

/// Merge verified restrictions and invalidate pins in the same record edit. A key
/// offered by a Register may be checked by `removes_member`, never recorded here.
pub fn merge(removed: &mut Vec<RemovedMember>, pins: &mut Vec<Member>, incoming: &[RemovedMember]) {
    for member in incoming {
        if !removed.contains(member) {
            removed.push(*member);
        }
    }

    // A pin can name another verified key for the same ID. Collect them all before
    // dropping any pin, including aliases under a newly denied key.
    for pin in pins.iter() {
        if removes_member(removed, pin.id, None) {
            let member = RemovedMember {
                id: pin.id,
                public_key: Some(pin.public_key),
            };
            if !removed.contains(&member) {
                removed.push(member);
            }
        }
    }
    pins.retain(|pin| !removes_member(removed, pin.id, Some(pin.public_key)));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    Active,
    Disputed,
    Removed,
}

/// The one reply an exact, authenticated binding can receive on a membership visit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Visit {
    Inventory,
    Conflict,
    Resolution(MachineId),
    Refusal,
}

#[must_use]
pub fn visit(serving: bool, caller: Standing, resolution: Option<MachineId>) -> Option<Visit> {
    match (serving, caller, resolution) {
        (true, Standing::Active, None) => Some(Visit::Inventory),
        (true, Standing::Active, Some(id)) => Some(Visit::Resolution(id)),
        (true, Standing::Disputed, _) => Some(Visit::Conflict),
        (true, Standing::Removed, _) => Some(Visit::Refusal),
        _ => None,
    }
}

#[must_use]
pub fn rivals(one: &Member, other: &Member) -> bool {
    one != other
        && (one.id == other.id
            || one.subnet == other.subnet
            || one.public_key == other.public_key
            || one.waypost_key == other.waypost_key)
}

/// A different contact may relay the warning issuer's own decision.
/// Otherwise it can release that warning only once the issuer has been removed.
#[must_use]
pub fn releases_warning(
    issuer: &Member,
    contact: &Member,
    author: &Member,
    removed: &[RemovedMember],
) -> bool {
    issuer == contact
        || issuer == author
        || removes_member(removed, issuer.id, Some(issuer.public_key))
}

/// Pass distinct verified bindings, including withdrawn history. A withdrawal
/// frees the subnet but never the keys of the withdrawn binding.
#[must_use]
pub fn standings(members: &[Member], removed: &[RemovedMember]) -> Vec<Standing> {
    let ids: BTreeSet<_> = removed.iter().map(|r| r.id).collect();
    let keys: BTreeSet<_> = removed
        .iter()
        .filter_map(|r| r.public_key.map(|key| key.0))
        .collect();
    let mut endpoints = BTreeSet::new();
    let mut wireguard = keys.clone();
    for member in members {
        if ids.contains(&member.id) || keys.contains(&member.public_key.0) {
            endpoints.insert(member.waypost_key.0);
            wireguard.insert(member.public_key.0);
        }
    }

    let mut result = Vec::with_capacity(members.len());
    let mut by_id = BTreeMap::new();
    let mut by_endpoint = BTreeMap::new();
    let mut by_key = BTreeMap::new();
    let mut by_subnet = BTreeMap::new();
    for (i, member) in members.iter().enumerate() {
        if endpoints.contains(&member.waypost_key.0) || wireguard.contains(&member.public_key.0) {
            result.push(Standing::Removed);
            continue;
        }
        let mut standing = Standing::Active;
        // MachineSubnet is a normalized /24, so overlap is equality.
        for other in [
            by_id.insert(member.id, i),
            by_endpoint.insert(member.waypost_key.0, i),
            by_key.insert(member.public_key.0, i),
            by_subnet.insert(member.subnet, i),
        ]
        .into_iter()
        .flatten()
        {
            standing = Standing::Disputed;
            *result.get_mut(other).expect("earlier binding") = Standing::Disputed;
        }
        result.push(standing);
    }
    result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Import {
    Refuse,
    WithdrawOnly,
    Complete,
}

/// Recheck at commit. Even a partial set can carry independently verified withdrawals.
#[must_use]
pub fn import(staged: u64, current: u64, sender_current: bool, complete: bool) -> Import {
    if staged != current || !sender_current {
        Import::Refuse
    } else if complete {
        Import::Complete
    } else {
        Import::WithdrawOnly
    }
}

#[must_use]
pub fn ready(restrictions_applied: bool, own_assignment: bool) -> bool {
    restrictions_applied && own_assignment
}
