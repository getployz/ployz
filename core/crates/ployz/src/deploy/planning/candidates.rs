//! Which Machines may take a Service's Containers, decided once per Machine on the
//! snapshot.

use ployz_core::{
    Claim, MachineName, MachineObservation, MembershipObservation, Namespace,
    PLACEMENT_ROWS_CAPABILITY, RequestedServiceSpec, ServicePlacementEligibility,
    ServicePlacementIneligibleReason, VOLUME_ORIGIN_CAPABILITY,
};

use crate::deploy::{DeploySnapshot, ServerAway};

/// Why a Machine cannot take a Service's Containers in this Deploy. A Machine marked
/// leaving is no exclusion: it is no placement rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Exclusion {
    /// The Service's placement names other Machines.
    PlacementMismatch,
    /// Membership says the Machine is down and no RPC went to it.
    Down,
    /// The Machine did not answer this Deploy's Container listing.
    Silent,
    /// The Machine does not accept this kind of work.
    WorkNotAccepted,
    /// The Service mounts a born Volume, and the Machine doesn't advertise that it checks
    /// where a Volume's data began.
    ChecksNoOrigins,
    /// The Service sets its replicas by rows, and the Machine's daemon says it doesn't
    /// read them.
    ReadsNoRows,
    /// The Service's new Containers carry a Free receipt, and the Machine doesn't take one.
    TakesNoFreeReceipt,
    /// Membership is neither up nor down: no RPC goes to the Machine. A refusal names
    /// no Machine for this reason.
    Unreached,
}

/// One Machine of a snapshot read for one Service: a candidate with its storage
/// eligibility, or excluded with the first reason that applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Candidacy {
    Candidate(ServicePlacementEligibility),
    Excluded(Exclusion),
}

/// The Machines of a snapshot, in snapshot order, each classified once for one Service.
pub(super) struct Candidates<'snapshot>(Vec<(&'snapshot MachineObservation, Candidacy)>);

impl DeploySnapshot {
    /// Classify each Machine for `requested` in `namespace`, whose new Containers carry a
    /// Free receipt when `free`.
    pub(super) fn candidates(
        &self,
        requested: &RequestedServiceSpec,
        namespace: &Namespace,
        free: bool,
    ) -> Candidates<'_> {
        let born = requested
            .volume_graph()
            .mounted_volumes()
            .any(|volume| volume.source.birth().is_some());
        Candidates(
            self.machines
                .iter()
                .map(|machine| {
                    let eligibility = requested.placement_eligibility_in_namespace(
                        namespace,
                        &machine.machine,
                        machine.storage.as_ref(),
                    );
                    let ineligible = |reason| ServicePlacementEligibility::Ineligible(reason);
                    let candidacy = if eligibility
                        == ineligible(ServicePlacementIneligibleReason::PlacementMismatch)
                    {
                        Candidacy::Excluded(Exclusion::PlacementMismatch)
                    } else if !machine.invites_rpc()
                        && machine.membership == MembershipObservation::Down
                    {
                        Candidacy::Excluded(Exclusion::Down)
                    } else if self.silent(machine) {
                        Candidacy::Excluded(Exclusion::Silent)
                    } else if eligibility
                        == ineligible(ServicePlacementIneligibleReason::WorkNotAccepted)
                    {
                        Candidacy::Excluded(Exclusion::WorkNotAccepted)
                    } else if !requested.rows.is_empty()
                        && machine.machine.runtime.claim(PLACEMENT_ROWS_CAPABILITY) == Claim::Lacks
                    {
                        Candidacy::Excluded(Exclusion::ReadsNoRows)
                    } else if born
                        && machine.machine.runtime.claim(VOLUME_ORIGIN_CAPABILITY)
                            != Claim::Advertises
                    {
                        Candidacy::Excluded(Exclusion::ChecksNoOrigins)
                    } else if free && !crate::build::takes_free_receipts(&machine.machine) {
                        Candidacy::Excluded(Exclusion::TakesNoFreeReceipt)
                    } else if !machine.invites_rpc() {
                        Candidacy::Excluded(Exclusion::Unreached)
                    } else {
                        Candidacy::Candidate(eligibility)
                    };
                    (machine, candidacy)
                })
                .collect(),
        )
    }
}

impl<'snapshot> Candidates<'snapshot> {
    /// The candidates with their storage eligibility, in snapshot order.
    pub(super) fn placeable(
        &self,
    ) -> Vec<(&'snapshot MachineObservation, ServicePlacementEligibility)> {
        self.0
            .iter()
            .filter_map(|(machine, candidacy)| match candidacy {
                Candidacy::Candidate(eligibility) => Some((*machine, *eligibility)),
                Candidacy::Excluded(_) => None,
            })
            .collect()
    }

    /// The Machines excluded for `why`, in snapshot order.
    pub(super) fn excluded(&self, why: Exclusion) -> Vec<&'snapshot MachineObservation> {
        self.0
            .iter()
            .filter(|(_, candidacy)| *candidacy == Candidacy::Excluded(why))
            .map(|(machine, _)| *machine)
            .collect()
    }

    /// Whether no Machine of the snapshot matches the Service's placement.
    pub(super) fn matches_none(&self) -> bool {
        self.0
            .iter()
            .all(|(_, candidacy)| *candidacy == Candidacy::Excluded(Exclusion::PlacementMismatch))
    }

    pub(super) fn away_in(
        &self,
        of: impl Fn(&ployz_core::Machine) -> bool,
    ) -> Option<Vec<(MachineName, ServerAway)>> {
        self.0
            .iter()
            .filter(|(machine, _)| of(&machine.machine))
            .map(|(machine, candidacy)| {
                let away = match candidacy {
                    Candidacy::Excluded(Exclusion::Down) => ServerAway::Down,
                    Candidacy::Excluded(Exclusion::Silent) => ServerAway::Silent,
                    Candidacy::Excluded(Exclusion::WorkNotAccepted) => ServerAway::TakesNoServices,
                    Candidacy::Excluded(Exclusion::Unreached) => ServerAway::Unreached,
                    Candidacy::Excluded(Exclusion::ReadsNoRows) => ServerAway::Outdated,
                    Candidacy::Excluded(
                        Exclusion::PlacementMismatch
                        | Exclusion::ChecksNoOrigins
                        | Exclusion::TakesNoFreeReceipt,
                    )
                    | Candidacy::Candidate(_) => {
                        return None;
                    }
                };
                Some((machine.machine.name.clone(), away))
            })
            .collect()
    }

    /// Whether the snapshot read no Machine.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
