//! Permanent membership restrictions in one Machine's record.

use ployz_core::{MachineId, RemovedMember, WireGuardPublicKey, authority::Member};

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
/// observer's current directory. Waypost projects conflicts between grants.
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
