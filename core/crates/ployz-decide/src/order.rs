//! Which in-process claims a piece of work on one Machine takes, and in what order
//! (`ployzd`'s `machine::local_machine::turns`). Work is admitted with the claims its slow
//! part needs and commits each visible effect under the claims that order it against the
//! work that reads it, so a rotation write waits only on its own Service's work and
//! never on another Service's Docker create.
//!
//! Every claim list is in [`Claim`]'s order, which is total, and no work takes a claim
//! below one it holds, so no two pieces of work wait on each other.

/// What a piece of work touches, which decides its claims. `S` names a Service.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Work<S> {
    /// A Docker create of a copy of the Service, then its start and record.
    Create(S),
    /// A rotation write, start or removal of one of the Service's copies.
    Service(S),
    /// The removal of a copy another copy replaced. A rename leaves the replacement under
    /// another name, so the removal also holds that name's claim: the replacement's
    /// rotation writes and stops, which decide whether its volumes go, wait for it.
    Retire { copy: S, replacement: S },
    /// A stop of one of the Service's copies, beside its other stops: a Deploy retires
    /// its old copies together, and each stop's grace runs beside the others'.
    Stop(S),
    /// A copy's withdrawal from routing, which a removal reads before it drops the
    /// volumes of the copy that copy replaced. It checks no access, so it waits on no
    /// work that runs alone.
    Withdraw(S),
    /// An image transfer, an in-place update or a policy edit, beside other work. A
    /// Management Client key staged, or activated in a slot that accepted none, is free
    /// work too: it trusts a key and stops trusting none, so no running work loses its
    /// caller to it.
    Free,
    /// Membership work: a Register, a join approval or a Forget of another Member. One
    /// runs at a time, so a Forget never lands between a Register's removal check and its
    /// answer, and no two rewrite this Machine's join proposals at once. It runs beside
    /// effects and waits on no create.
    Members,
    /// Work that runs alone: sealing, enrollment, Leave, doors, preview close.
    Whole,
    /// A change to the keys this Machine trusts, which runs alone between Volume steps.
    Keys,
    /// A delete of a Docker Volume by its copy: it reads which copy the name designates
    /// and deletes it, alone and between switch steps, so no create, restore or switch
    /// step makes the name another copy between the read and the delete.
    VolumeDelete,
}

/// One claim, in the order work takes them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Claim<S> {
    /// One of a few stop slots: Docker stops of this Machine's copies run a few at a
    /// time, so a Deploy that retires every old copy at once doesn't pile them on
    /// Docker past its client's timeout on a slow disk. It comes first, so a stop waiting
    /// for a slot holds neither its Service nor the access gate.
    Stops,
    /// The Machine's Volume switch: a key change lands only between switch steps.
    Switch,
    /// The create lock: creates run one at a time, and work that runs alone waits for
    /// the one under way.
    Creates,
    /// The membership lock: membership work runs one at a time.
    Members,
    /// One Service: exclusive for its rotation writes, starts, removals and a create's
    /// start, shared for its stops and withdrawals.
    Service(S, Side),
    /// The access gate: an effect holds it shared while it checks its caller and acts,
    /// and a key change or work that runs alone holds it exclusive.
    Gate(Side),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    Shared,
    Exclusive,
}

impl<S: Clone + Ord> Work<S> {
    /// The claims held from admission until the work ends: the slow part of a create
    /// runs under these alone.
    #[must_use]
    pub fn admit(&self) -> Vec<Claim<S>> {
        match self {
            Self::Create(_) | Self::Whole => vec![Claim::Creates],
            Self::Keys | Self::VolumeDelete => vec![Claim::Switch, Claim::Creates],
            Self::Members => vec![Claim::Members],
            Self::Service(_)
            | Self::Retire { .. }
            | Self::Stop(_)
            | Self::Withdraw(_)
            | Self::Free => Vec::new(),
        }
    }

    /// The claims each visible effect takes after [`Self::admit`]'s, and releases when
    /// it ends. The caller's access is checked under the gate.
    #[must_use]
    pub fn commit(&self) -> Vec<Claim<S>> {
        match self {
            Self::Create(service) | Self::Service(service) => {
                vec![
                    Claim::Service(service.clone(), Side::Exclusive),
                    Claim::Gate(Side::Shared),
                ]
            }
            Self::Retire { copy, replacement } => {
                let mut claims = vec![Claim::Service(copy.clone(), Side::Exclusive)];
                if replacement != copy {
                    claims.push(Claim::Service(replacement.clone(), Side::Exclusive));
                    claims.sort();
                }
                claims.push(Claim::Gate(Side::Shared));
                claims
            }
            Self::Stop(service) => vec![
                Claim::Stops,
                Claim::Service(service.clone(), Side::Shared),
                Claim::Gate(Side::Shared),
            ],
            Self::Withdraw(service) => vec![Claim::Service(service.clone(), Side::Shared)],
            Self::Free | Self::Members => vec![Claim::Gate(Side::Shared)],
            Self::Whole | Self::Keys | Self::VolumeDelete => vec![Claim::Gate(Side::Exclusive)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Claim, Work};

    #[test]
    fn every_work_takes_its_claims_in_order() {
        for work in [
            Work::Create(1),
            Work::Service(1),
            Work::Retire {
                copy: 2,
                replacement: 1,
            },
            Work::Stop(1),
            Work::Withdraw(1),
            Work::Free,
            Work::Members,
            Work::Whole,
            Work::Keys,
            Work::VolumeDelete,
        ] {
            let claims: Vec<Claim<u8>> = work.admit().into_iter().chain(work.commit()).collect();
            assert!(
                claims
                    .windows(2)
                    .all(|pair| matches!(pair, [a, b] if a < b)),
                "{work:?}"
            );
        }
    }
}
