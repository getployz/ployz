//! Qualify existing snapshot warnings against bound work, never the whole desired target.

use std::collections::{BTreeMap, BTreeSet};

use super::DeploySnapshot;
use crate::deploy::ListingGapKind;
use ployz_core::{
    DeployWarning, DockerVolumeName, MachineId, MachineObservation, MembershipEvidence, Namespace,
    ObservationGap, ObservationGapReason, ObservationKind, QualifiedService, RequestedServiceSpec,
    ServiceMode, ServicePlacementEligibility, ServiceRemovals,
};

/// `removals` names the Services this Deploy must take out wherever they run, and
/// `retiring` the ones it plans to, pruned Services included. A Machine it could
/// not check may hold a copy of one it never saw, so every such Machine is a gap:
/// the report names it, and the next full Deploy prunes that copy.
pub(super) fn warnings(
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    retiring: &[QualifiedService],
    removals: &ServiceRemovals,
    snapshot: &DeploySnapshot,
) -> Vec<DeployWarning> {
    let mut warnings: Vec<DeployWarning> = snapshot
        .listing_gaps()
        .map(|gap| match gap.kind {
            ListingGapKind::Failed(error) => {
                let note = gap
                    .large_packets
                    .then(|| snapshot.machine(gap.machine))
                    .flatten()
                    .map(|machine| crate::deploy::dropped_note(&machine.machine.name));
                DeployWarning::ObservationFailed {
                    gap: None,
                    kind: ObservationKind::Container,
                    machine_id: gap.machine,
                    machine_name: None,
                    message: format!(
                        "{}{}",
                        ployz_core::error_chain::row(error),
                        note.unwrap_or_default()
                    ),
                }
            }
            ListingGapKind::Omitted => DeployWarning::ObservationOmitted {
                gap: None,
                kind: ObservationKind::Container,
                machine_id: gap.machine,
            },
        })
        .collect();
    warnings.extend(snapshot.volume_snapshot.deploy_warnings());
    for warning in &mut warnings {
        if let DeployWarning::ObservationFailed {
            kind: ObservationKind::Volume,
            machine_id,
            message,
            ..
        } = warning
            && let Some(note) = volume_large_packets_note(snapshot, *machine_id)
        {
            message.push_str(&note);
        }
    }
    // Unrecognized membership gets no RPC, as Down does, but proves nothing about
    // the Server. Its omission is an observation that failed, with that as the cause.
    for warning in &mut warnings {
        if let DeployWarning::ObservationOmitted {
            kind,
            machine_id,
            gap: None,
        } = *warning
            && snapshot.machines.iter().any(|machine| {
                machine.machine.id == machine_id
                    && matches!(
                        machine.membership_evidence,
                        Some(MembershipEvidence::Unrecognized { .. })
                    )
            })
        {
            *warning = DeployWarning::ObservationFailed {
                gap: None,
                kind,
                machine_id,
                machine_name: None,
                message: "this Entry doesn't recognize its membership, so it wasn't asked".into(),
            };
        }
    }
    // Machines whose old copies may serve beside this Deploy's new ones; a gap
    // that only a removal opened starts no new copy there.
    let mut serving_beside = std::collections::BTreeSet::new();
    for warning in &mut warnings {
        let (kind, machine_id, gap, failed) = match warning {
            DeployWarning::ObservationFailed {
                kind,
                machine_id,
                gap,
                ..
            } => (*kind, *machine_id, gap, true),
            DeployWarning::ObservationOmitted {
                kind,
                machine_id,
                gap,
            } => (*kind, *machine_id, gap, false),
            DeployWarning::StorageHeadroom { .. }
            | DeployWarning::RetiredDiskDisclaimer
            | DeployWarning::StorageObservationUnknown { .. }
            | DeployWarning::IngressHostname { .. }
            | DeployWarning::ObserverRelativeHostnameConflict
            | DeployWarning::SkippedDependencyHealth { .. }
            | DeployWarning::ImagePortMismatch { .. }
            | DeployWarning::LeftRunning { .. }
            | DeployWarning::CleanupUnconfirmed { .. }
            | DeployWarning::MixedAfterReturn { .. }
            | DeployWarning::RouteReadUnanswered { .. }
            | DeployWarning::MovedOff { .. }
            | DeployWarning::CopiesShare { .. }
            | DeployWarning::NotInStore { .. }
            | DeployWarning::SnapshotMissed { .. }
            | DeployWarning::Moved { .. }
            | DeployWarning::WentBack { .. }
            | DeployWarning::OldCopy { .. }
            | DeployWarning::Unrecognized => continue,
        };
        let Some(machine) = snapshot.machine(machine_id) else {
            continue;
        };
        if !failed && machine.membership_evidence != Some(MembershipEvidence::Down) {
            continue;
        }
        let candidate = requested.iter().any(|spec| {
            relevant_kind(kind, spec)
                && !matches!(
                    ployz_core::requested_placement_eligibility(
                        spec,
                        namespace,
                        &machine.machine,
                        machine.storage.as_ref()
                    ),
                    ServicePlacementEligibility::Ineligible(_)
                )
        });
        let removing =
            kind == ObservationKind::Container && (!removals.is_empty() || !retiring.is_empty());
        let replacing =
            candidate || affected_existing(kind, machine_id, namespace, requested, &[], snapshot);
        if replacing && kind == ObservationKind::Container {
            serving_beside.insert(machine_id);
        }
        if replacing
            || removing
            || affected_existing(kind, machine_id, namespace, requested, retiring, snapshot)
        {
            *gap = Some(ObservationGap {
                machine_name: machine.machine.name.clone(),
                reason: if failed {
                    ObservationGapReason::Failed
                } else if snapshot.down_with_full_disk.contains(&machine_id) {
                    ObservationGapReason::DiskFull
                } else {
                    ObservationGapReason::Down
                },
            });
        }
    }
    warnings.extend(snapshot.prune_unread.iter().map(|(&machine_id, error)| {
        DeployWarning::ObservationFailed {
            gap: None,
            kind: ObservationKind::Container,
            machine_id,
            machine_name: None,
            message: ployz_core::error_chain::row(error),
        }
    }));
    // A Server outside this Deploy's work leaves no gap, but its failure still names
    // it, unless another Server shares that name and only the ID tells them apart.
    for warning in &mut warnings {
        if let DeployWarning::ObservationFailed {
            machine_id,
            machine_name,
            gap: None,
            ..
        } = warning
            && let Some(machine) = snapshot.machine(*machine_id)
            && !snapshot.machines.iter().any(|other| {
                other.machine.id != *machine_id && other.machine.name == machine.machine.name
            })
        {
            *machine_name = Some(machine.machine.name.clone());
        }
    }
    // Its old copies were never observed, so no cleanup report reaches them;
    // they keep running until the next Deploy, and serve beside the new copies
    // unless their Machine restarts and its boot pass confirms the new ones.
    let away: Vec<DeployWarning> = warnings
        .iter()
        .filter_map(|warning| {
            let (DeployWarning::ObservationFailed {
                kind: ObservationKind::Container,
                machine_id,
                gap: Some(gap),
                ..
            }
            | DeployWarning::ObservationOmitted {
                kind: ObservationKind::Container,
                machine_id,
                gap: Some(gap),
            }) = warning
            else {
                return None;
            };
            if !serving_beside.contains(machine_id) {
                return None;
            }
            Some(DeployWarning::MixedAfterReturn {
                machine: gap.machine_name.to_string(),
            })
        })
        .collect();
    warnings.extend(away);
    warnings
}

pub(super) fn release_unpicked(
    warnings: &mut Vec<DeployWarning>,
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    removing: bool,
    snapshot: &DeploySnapshot,
    picked: &BTreeSet<MachineId>,
    first_copies: &BTreeMap<DockerVolumeName, MachineId>,
) {
    let Some(holders) = &snapshot.known_namespace_holders else {
        return;
    };
    if removing {
        return;
    }
    let mut released = BTreeSet::new();
    let mut mixed = BTreeSet::new();
    for warning in warnings.iter_mut() {
        let (kind, machine_id, down) = match warning {
            DeployWarning::ObservationFailed {
                kind,
                machine_id,
                gap: Some(gap),
                ..
            }
            | DeployWarning::ObservationOmitted {
                kind,
                machine_id,
                gap: Some(gap),
            } => (
                *kind,
                *machine_id,
                matches!(
                    gap.reason,
                    ObservationGapReason::Down | ObservationGapReason::DiskFull
                ),
            ),
            DeployWarning::ObservationFailed { gap: None, .. }
            | DeployWarning::ObservationOmitted { gap: None, .. }
            | DeployWarning::StorageHeadroom { .. }
            | DeployWarning::RetiredDiskDisclaimer
            | DeployWarning::StorageObservationUnknown { .. }
            | DeployWarning::IngressHostname { .. }
            | DeployWarning::ObserverRelativeHostnameConflict
            | DeployWarning::SkippedDependencyHealth { .. }
            | DeployWarning::ImagePortMismatch { .. }
            | DeployWarning::LeftRunning { .. }
            | DeployWarning::CleanupUnconfirmed { .. }
            | DeployWarning::MixedAfterReturn { .. }
            | DeployWarning::RouteReadUnanswered { .. }
            | DeployWarning::MovedOff { .. }
            | DeployWarning::CopiesShare { .. }
            | DeployWarning::NotInStore { .. }
            | DeployWarning::SnapshotMissed { .. }
            | DeployWarning::Moved { .. }
            | DeployWarning::WentBack { .. }
            | DeployWarning::OldCopy { .. }
            | DeployWarning::Unrecognized => continue,
        };
        let Some(machine) = snapshot.machine(machine_id) else {
            continue;
        };
        if !(down || unanswered(snapshot, kind, machine))
            || picked.contains(&machine_id)
            || holders.contains(&machine_id)
            || first_copies.values().any(|home| *home == machine_id)
            || runs_a_global_service(namespace, requested, machine)
            || affected_existing(kind, machine_id, namespace, requested, &[], snapshot)
        {
            continue;
        }
        released.insert(machine_id);
        if kind == ObservationKind::Container {
            mixed.insert(machine.machine.name.clone());
        }
        if let DeployWarning::ObservationFailed { gap, .. } = warning {
            *gap = None;
        } else {
            *warning = DeployWarning::ObservationFailed {
                gap: None,
                kind,
                machine_id,
                machine_name: None,
                message: "this Entry observed it Down, so it wasn't asked".into(),
            };
        }
    }
    mixed.retain(|name| {
        snapshot
            .machines
            .iter()
            .filter(|machine| machine.machine.name == *name)
            .count()
            == 1
    });
    warnings.retain(|warning| match warning {
        DeployWarning::MixedAfterReturn { machine } => {
            !mixed.iter().any(|name| name.as_str() == machine)
        }
        DeployWarning::MovedOff { machine, .. } => !mixed.contains(machine),
        DeployWarning::StorageHeadroom { .. }
        | DeployWarning::RetiredDiskDisclaimer
        | DeployWarning::ObservationFailed { .. }
        | DeployWarning::ObservationOmitted { .. }
        | DeployWarning::StorageObservationUnknown { .. }
        | DeployWarning::IngressHostname { .. }
        | DeployWarning::ObserverRelativeHostnameConflict
        | DeployWarning::SkippedDependencyHealth { .. }
        | DeployWarning::ImagePortMismatch { .. }
        | DeployWarning::LeftRunning { .. }
        | DeployWarning::CleanupUnconfirmed { .. }
        | DeployWarning::CopiesShare { .. }
        | DeployWarning::NotInStore { .. }
        | DeployWarning::SnapshotMissed { .. }
        | DeployWarning::Moved { .. }
        | DeployWarning::WentBack { .. }
        | DeployWarning::OldCopy { .. }
        | DeployWarning::RouteReadUnanswered { .. }
        | DeployWarning::Unrecognized => true,
    });
    for warning in warnings.iter_mut() {
        if let DeployWarning::ObservationFailed {
            machine_id,
            machine_name: machine_name @ None,
            gap: None,
            ..
        } = warning
            && released.contains(machine_id)
            && let Some(machine) = snapshot.machine(*machine_id)
            && snapshot
                .machines
                .iter()
                .filter(|other| other.machine.name == machine.machine.name)
                .count()
                == 1
        {
            *machine_name = Some(machine.machine.name.clone());
        }
    }
}

fn unanswered(
    snapshot: &DeploySnapshot,
    kind: ObservationKind,
    machine: &MachineObservation,
) -> bool {
    match kind {
        ObservationKind::Container => snapshot.silent(machine),
        ObservationKind::Volume => {
            snapshot
                .volume_snapshot
                .machine_failures
                .iter()
                .any(|failure| {
                    failure.machine_id == machine.machine.id && failure.error.target_unanswered()
                })
        }
        ObservationKind::Unrecognized => false,
    }
}

fn runs_a_global_service(
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    machine: &MachineObservation,
) -> bool {
    requested.iter().any(|spec| {
        matches!(spec.mode, ServiceMode::Global)
            && !matches!(
                ployz_core::requested_placement_eligibility(
                    spec,
                    namespace,
                    &machine.machine,
                    machine.storage.as_ref()
                ),
                ServicePlacementEligibility::Ineligible(_)
            )
    })
}

fn relevant_kind(kind: ObservationKind, spec: &RequestedServiceSpec) -> bool {
    match kind {
        ObservationKind::Container | ObservationKind::Unrecognized => true,
        ObservationKind::Volume => spec
            .volume_graph()
            .mounted_volumes()
            .any(|volume| volume.source.docker_volume_name().is_some()),
    }
}

fn affected_existing(
    kind: ObservationKind,
    machine: MachineId,
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    retiring: &[QualifiedService],
    snapshot: &DeploySnapshot,
) -> bool {
    snapshot.containers.iter().any(|container| {
        container.machine_id == machine
            && container.namespace == *namespace
            && (requested
                .iter()
                .any(|spec| spec.name == container.resolved_spec.name)
                || retiring
                    .iter()
                    .any(|service| service.name == container.resolved_spec.name))
            && match kind {
                ObservationKind::Container | ObservationKind::Unrecognized => true,
                ObservationKind::Volume => container
                    .resolved_spec
                    .volume_graph()
                    .mounted_volumes()
                    .any(|volume| volume.source.docker_volume_name().is_some()),
            }
    })
}

/// [`crate::deploy::large_packets_note`] for the Server's failed Volume observation,
/// which [`crate::deploy::unanswered_message`] adds when execution reports it again.
fn volume_large_packets_note(snapshot: &DeploySnapshot, machine_id: MachineId) -> Option<String> {
    let failure = snapshot
        .volume_snapshot
        .machine_failures
        .iter()
        .find(|failure| failure.machine_id == machine_id && failure.error.target_unanswered())?;
    let machine = snapshot.machine(machine_id)?;
    crate::deploy::large_packets_note(machine, &failure.error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{
        LargePackets, MachineFailure, MachineObservation, MembershipObservation, PathObservation,
        RpcError, RpcErrorCode,
    };

    fn failed_message(path: Option<PathObservation>, error: RpcError) -> String {
        let machine = crate::global_fixtures::machine('a', "web-2");
        let mut observed = MachineObservation::new(machine.clone(), MembershipObservation::Up);
        observed.path = path;
        let snapshot = DeploySnapshot {
            machines: vec![observed],
            container_failures: vec![MachineFailure {
                machine_id: machine.id,
                error,
            }],
            ..Default::default()
        };
        let warnings = warnings(
            &Namespace::system(),
            &[],
            &[],
            &ServiceRemovals::default(),
            &snapshot,
        );
        let [DeployWarning::ObservationFailed { message, .. }] = warnings.as_slice() else {
            panic!("expected one observation failure, got {warnings:?}");
        };
        message.clone()
    }

    #[test]
    fn an_unanswered_observation_names_large_packets_the_entry_finds_dropped() {
        let timed_out = || {
            RpcError::unanswered_target(
                RpcErrorCode::Unavailable,
                "target Machine RPC timed out".into(),
            )
        };
        let dropped = Some(PathObservation {
            mtu: 1420,
            large_packets: LargePackets::Dropped,
            lowered: false,
        });
        assert_eq!(
            failed_message(dropped, timed_out()),
            "target Machine RPC timed out; large packets to web-2 are dropped on its mesh path from the Server this command entered by"
        );
        assert_eq!(
            failed_message(None, timed_out()),
            "target Machine RPC timed out",
            "a path the entry didn't find dropping large packets names no cause"
        );
        let refused = RpcError::conflict("refused");
        assert_eq!(
            failed_message(dropped, refused),
            "refused",
            "a Server that answered keeps its own words"
        );
    }

    #[test]
    fn execution_words_an_unanswered_listing_as_planning_did() {
        let dropped = Some(PathObservation {
            mtu: 1420,
            large_packets: LargePackets::Dropped,
            lowered: false,
        });
        let error = RpcError::unanswered_target(
            RpcErrorCode::Unavailable,
            "target Machine RPC timed out".into(),
        );
        let mut machine = MachineObservation::new(
            crate::global_fixtures::machine('a', "web-2"),
            MembershipObservation::Suspect,
        );
        machine.path = dropped;
        // The notices dedupe by message, so the two read as one.
        assert_eq!(
            crate::deploy::unanswered_message(&machine, &error),
            failed_message(dropped, error)
        );
    }

    #[test]
    fn a_silent_server_is_a_listing_gap_whatever_its_membership_and_an_answer_never_is() {
        let dropped = Some(PathObservation {
            mtu: 1420,
            large_packets: LargePackets::Dropped,
            lowered: false,
        });
        let observed = |path| {
            let mut machine = MachineObservation::new(
                crate::global_fixtures::machine('a', "web-2"),
                MembershipObservation::Up,
            );
            machine.path = path;
            machine
        };
        let silent = || {
            RpcError::unanswered_target(
                RpcErrorCode::Unavailable,
                "target Machine RPC timed out".into(),
            )
        };
        let gap = crate::deploy::listing_gap;
        // An Up Server whose daemon took the call and never replied, as a frozen one does.
        assert!(gap(&silent()));
        let undialed = silent().undialed_target();
        assert!(gap(&undialed));
        assert_eq!(
            crate::deploy::unanswered_message(&observed(dropped), &undialed),
            "target Machine RPC timed out",
            "a failed dial's notice doesn't blame large packets"
        );
        assert!(!gap(&RpcError::conflict("refused")));
    }

    /// Only a listing left unanswered over a path the entry finds dropping large packets
    /// gives the plan that cause, for the notices execution words later (#3521).
    #[test]
    fn the_plan_keeps_the_servers_whose_listing_large_packets_explain() {
        use crate::deploy::planning::ingress_repairs::servers;

        let dropped = Some(PathObservation {
            mtu: 1420,
            large_packets: LargePackets::Dropped,
            lowered: false,
        });
        let silent = || {
            RpcError::unanswered_target(
                RpcErrorCode::Unavailable,
                "target Machine RPC timed out".into(),
            )
        };
        let machines = [
            crate::global_fixtures::machine('1', "web-1"),
            crate::global_fixtures::machine('2', "web-2"),
            crate::global_fixtures::machine('3', "web-3"),
            crate::global_fixtures::machine('4', "web-4"),
        ];
        let mut snapshot = servers(&machines, Vec::new());
        // web-2 is silent over a dropping path; web-3 too, but the router never dialed
        // it; web-4's path drops, but it answered.
        for (observed, membership) in snapshot.machines.iter_mut().skip(1).zip([
            MembershipObservation::Up,
            MembershipObservation::Suspect,
            MembershipObservation::Up,
        ]) {
            observed.membership = membership;
            observed.path = dropped;
        }
        snapshot.container_failures = vec![
            MachineFailure {
                machine_id: machines[1].id,
                error: silent(),
            },
            MachineFailure {
                machine_id: machines[2].id,
                error: silent().undialed_target(),
            },
        ];

        let spec = crate::global_fixtures::requested(ployz_core::ServiceMode::Global);
        let intent = ployz_core::DeployIntent::apply_all(
            ployz_core::Namespace::parse("app").unwrap(),
            [&spec],
            ployz_core::PlanOptions::default(),
        );
        let plan = crate::deploy::plan_deploy(&intent, &snapshot).expect("a plan");

        assert_eq!(
            &plan.facts().dropped_large_packets,
            &std::collections::BTreeSet::from([machines[1].id])
        );
    }

    /// Every way a Machine's Container listing goes missing, in one snapshot: what the
    /// plan warns, which Machines it keeps as unobserved or dropping large packets, and
    /// what the ingress repairs and the placement exclusion read of each.
    #[test]
    fn each_missing_listing_reads_the_same_everywhere_it_is_used() {
        use crate::deploy::planning::ingress_repairs::servers;
        use crate::deploy::{SlotAction, plan_ingress_repairs};

        let dropped = Some(PathObservation {
            mtu: 1420,
            large_packets: LargePackets::Dropped,
            lowered: false,
        });
        let silent = || {
            RpcError::unanswered_target(
                RpcErrorCode::Unavailable,
                "target Machine RPC timed out".into(),
            )
        };
        let machines = ['1', '2', '3', '4', '5', '6']
            .map(|hex| crate::global_fixtures::machine(hex, &format!("web-{hex}")));
        let named = |hex: char| {
            machines
                .iter()
                .find(|machine| machine.name.as_str() == format!("web-{hex}"))
                .expect("a fixture Machine")
                .id
        };
        let mut snapshot = servers(&machines, Vec::new());
        for observed in &mut snapshot.machines {
            if observed.machine.id == named('2') {
                observed.path = dropped;
            } else if observed.machine.id == named('3') {
                observed.membership = MembershipObservation::Suspect;
            } else if observed.machine.id == named('4') {
                observed.membership = MembershipObservation::Down;
            }
        }
        snapshot.container_failures = vec![
            MachineFailure {
                machine_id: named('2'),
                error: silent(),
            },
            MachineFailure {
                machine_id: named('3'),
                error: silent(),
            },
            MachineFailure {
                machine_id: named('1'),
                error: RpcError::conflict("refused"),
            },
        ];
        snapshot.container_omissions = vec![named('4'), named('5')];

        let spec = crate::global_fixtures::requested(ployz_core::ServiceMode::Global);
        let intent = ployz_core::DeployIntent::apply_all(
            ployz_core::Namespace::parse("app").unwrap(),
            [&spec],
            ployz_core::PlanOptions::default(),
        );
        let plan = crate::deploy::plan_deploy(&intent, &snapshot).expect("a plan");

        let container_warnings: Vec<String> = plan
            .preview()
            .warnings
            .iter()
            .filter(|warning| {
                matches!(
                    warning,
                    DeployWarning::ObservationFailed {
                        kind: ObservationKind::Container,
                        ..
                    } | DeployWarning::ObservationOmitted {
                        kind: ObservationKind::Container,
                        ..
                    }
                )
            })
            .map(|warning| format!("{warning:?}"))
            .collect();
        let failed = |hex: char, message: &str| {
            format!(
                "ObservationFailed {{ gap: Some(ObservationGap {{ machine_name: MachineName(\"web-{hex}\"), reason: Failed }}), kind: Container, machine_id: {:?}, machine_name: None, message: {message:?} }}",
                named(hex)
            )
        };
        let omitted = |hex: char| {
            format!(
                "ObservationOmitted {{ gap: None, kind: Container, machine_id: {:?} }}",
                named(hex)
            )
        };
        assert_eq!(
            container_warnings,
            [
                failed(
                    '2',
                    "target Machine RPC timed out; large packets to web-2 are dropped on its mesh path from the Server this command entered by"
                ),
                failed('3', "target Machine RPC timed out"),
                failed('1', "refused"),
                omitted('4'),
                omitted('5'),
            ]
        );

        assert_eq!(
            &plan.facts().dropped_large_packets,
            &std::collections::BTreeSet::from([named('2')])
        );
        assert_eq!(
            &plan.facts().unobserved_containers,
            &std::collections::BTreeSet::from([
                named('1'),
                named('2'),
                named('3'),
                named('4'),
                named('5')
            ])
        );
        let silent_on =
            |hex: char| snapshot.silent(snapshot.machine(named(hex)).expect("a snapshot Machine"));
        assert!(silent_on('2'));
        assert!(silent_on('3'));
        assert!(!silent_on('1'));
        assert!(!silent_on('5'));

        let causes: Vec<(MachineId, String)> = plan_ingress_repairs(&snapshot)
            .into_iter()
            .filter_map(|repair| match repair.action {
                SlotAction::Unchecked(cause) => Some((repair.machine_id, cause)),
                SlotAction::Create | SlotAction::Start(_) | SlotAction::Restarting(_) => None,
            })
            .collect();
        assert_eq!(
            causes,
            [
                (named('1'), "refused".to_owned()),
                (named('2'), "target Machine RPC timed out".to_owned()),
                (named('3'), "target Machine RPC timed out".to_owned()),
                (named('5'), "no answer".to_owned()),
            ]
        );
    }

    #[test]
    fn an_unanswered_server_the_deploy_neither_picked_nor_holds_is_only_named() {
        use ployz_core::ServiceMode;
        let a = crate::global_fixtures::machine('a', "web-1");
        let b = crate::global_fixtures::machine('b', "web-2");
        let replicated = crate::global_fixtures::requested(ServiceMode::Replicated {
            replicas: std::num::NonZeroU32::MIN,
        });
        let global = crate::global_fixtures::requested(ServiceMode::Global);
        let gap_on_b = |spec: &RequestedServiceSpec,
                        holders: Option<BTreeSet<MachineId>>,
                        removing: bool,
                        picked: &[MachineId]| {
            let snapshot = DeploySnapshot {
                machines: [&a, &b]
                    .map(|machine| {
                        MachineObservation::new(machine.clone(), MembershipObservation::Up)
                    })
                    .to_vec(),
                container_failures: vec![MachineFailure {
                    machine_id: b.id,
                    error: RpcError::unanswered_target(
                        RpcErrorCode::Unavailable,
                        "target Machine RPC timed out".into(),
                    ),
                }],
                known_namespace_holders: holders,
                ..Default::default()
            };
            let namespace = Namespace::parse("shop").unwrap();
            let requested = std::slice::from_ref(spec);
            let mut warnings = warnings(
                &namespace,
                requested,
                &[],
                &ServiceRemovals::default(),
                &snapshot,
            );
            release_unpicked(
                &mut warnings,
                &namespace,
                requested,
                removing,
                &snapshot,
                &picked.iter().copied().collect(),
                &BTreeMap::new(),
            );
            warnings
                .iter()
                .any(|warning| warning.observation_gap().is_some())
        };
        let none = Some(BTreeSet::new());
        assert!(!gap_on_b(&replicated, none.clone(), false, &[a.id]));
        assert!(gap_on_b(&replicated, None, false, &[a.id]));
        assert!(gap_on_b(
            &replicated,
            Some(BTreeSet::from([b.id])),
            false,
            &[a.id]
        ));
        assert!(gap_on_b(&replicated, none.clone(), true, &[a.id]));
        assert!(gap_on_b(&replicated, none.clone(), false, &[b.id]));
        assert!(gap_on_b(&global, none, false, &[a.id]));
    }

    #[test]
    fn a_down_server_the_deploy_neither_picked_nor_holds_is_named_down() {
        use ployz_core::ServiceMode;
        let a = crate::global_fixtures::machine('a', "web-1");
        let b = crate::global_fixtures::machine('b', "web-2");
        let spec = crate::global_fixtures::requested(ServiceMode::Replicated {
            replicas: std::num::NonZeroU32::MIN,
        });
        let snapshot = DeploySnapshot {
            machines: vec![
                MachineObservation::new(a.clone(), MembershipObservation::Up),
                {
                    let mut down = MachineObservation::new(b.clone(), MembershipObservation::Down);
                    down.membership_evidence = Some(MembershipEvidence::Down);
                    down
                },
            ],
            container_omissions: vec![b.id],
            known_namespace_holders: Some(BTreeSet::new()),
            ..Default::default()
        };
        let namespace = Namespace::parse("shop").unwrap();
        let requested = std::slice::from_ref(&spec);
        let mut warnings = warnings(
            &namespace,
            requested,
            &[],
            &ServiceRemovals::default(),
            &snapshot,
        );
        release_unpicked(
            &mut warnings,
            &namespace,
            requested,
            false,
            &snapshot,
            &BTreeSet::from([a.id]),
            &BTreeMap::new(),
        );
        let lines: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        assert!(
            warnings
                .iter()
                .all(|warning| warning.observation_gap().is_none()),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("web-2") && line.contains("Down")),
            "{lines:?}"
        );
    }
}
