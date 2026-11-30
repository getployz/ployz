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
    /// A stop of one of the Service's copies, beside its other stops: a Deploy retires
    /// its old copies together, and each stop's grace runs beside the others'.
    Stop(S),
    /// A copy's withdrawal from routing, which a removal reads before it drops the
    /// volumes of the copy that copy replaced. It checks no access, so it waits on no
    /// work that runs alone.
    Withdraw(S),
    /// An image transfer, an in-place update or a policy edit, beside other work.
    Free,
    /// Work that runs alone: sealing, enrollment, departure, doors, preview close.
    Whole,
    /// A change to the keys this Machine trusts, which runs alone between Volume steps.
    Keys,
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
    /// The create slots: shared, creates run a few at a time; exclusive, work that runs
    /// alone waits out every create under way.
    Creates(Side),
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

impl<S: Clone> Work<S> {
    /// The claims held from admission until the work ends: the slow part of a create
    /// runs under these alone.
    #[must_use]
    pub fn admit(&self) -> Vec<Claim<S>> {
        match self {
            Self::Create(_) => vec![Claim::Creates(Side::Shared)],
            Self::Whole => vec![Claim::Creates(Side::Exclusive)],
            Self::Keys => vec![Claim::Switch, Claim::Creates(Side::Exclusive)],
            Self::Service(_) | Self::Stop(_) | Self::Withdraw(_) | Self::Free => Vec::new(),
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
            Self::Stop(service) => vec![
                Claim::Stops,
                Claim::Service(service.clone(), Side::Shared),
                Claim::Gate(Side::Shared),
            ],
            Self::Withdraw(service) => vec![Claim::Service(service.clone(), Side::Shared)],
            Self::Free => vec![Claim::Gate(Side::Shared)],
            Self::Whole | Self::Keys => vec![Claim::Gate(Side::Exclusive)],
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
            Work::Stop(1),
            Work::Withdraw(1),
            Work::Free,
            Work::Whole,
            Work::Keys,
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
