use ployz_core::{MachineId, MachineObservation, MembershipObservation};

use super::required_ackers;
use crate::{machine::test_support::ApprovingCluster, owners::ViewedMachines};

#[test]
fn an_unknown_or_disabled_proxy_must_answer_for_itself() {
    let mut machine = ApprovingCluster::new(1).admitting;
    machine.accepts_ingress = false;
    let missing = MachineId::random();
    let membership = required_ackers(&ViewedMachines::new(vec![machine.clone()], vec![missing]));

    assert!(!membership.ackers.complete());
    assert_eq!(
        membership.ackers.unacked(|id| *id == machine.id),
        vec![missing.as_str().to_owned()]
    );
    assert_eq!(
        membership.ackers.unacked(|id| *id == missing),
        vec![machine.name.to_string()]
    );
}

#[test]
fn a_server_whose_profile_expired_is_listed_and_still_has_to_answer() {
    let off = ApprovingCluster::new(1).admitting;
    let view = ViewedMachines::new(vec![off.clone()], vec![off.id]);
    let ackers = required_ackers(&view).ackers;

    assert!(ackers.complete());
    assert_eq!(ackers.unacked(|_| false), vec![off.name.to_string()]);
}

#[test]
fn empty_or_disputed_membership_cannot_authorize_cleanup() {
    let mut view = ViewedMachines::new(Vec::new(), Vec::new());
    let absent = required_ackers(&view);
    assert!(!absent.ackers.complete());
    assert!(!absent.ackers.unacked(|_| true).is_empty());

    let machine = ApprovingCluster::new(1).admitting;
    view = ViewedMachines::new(vec![machine.clone()], Vec::new());
    assert!(required_ackers(&view).ackers.complete());
    view.conflicts.push(MachineObservation::new(
        machine,
        MembershipObservation::Unknown,
    ));
    let disputed = required_ackers(&view);
    assert!(!disputed.ackers.complete());
    assert!(disputed.proxies().is_empty());
    assert!(!disputed.ackers.unacked(|_| true).is_empty());
}
