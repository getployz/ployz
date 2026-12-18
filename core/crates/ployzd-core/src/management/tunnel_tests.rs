use super::cluster_network;
use crate::machine::{LocalMachineStore, test_support::ApprovingCluster};

#[test]
fn only_participating_servers_tunnel_on_the_network_in_the_sealed_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = LocalMachineStore::open(dir.path()).unwrap();
    store
        .enroll(ApprovingCluster::new(1).join(store.record()))
        .unwrap();
    store
        .apply_join_restrictions(
            &crate::machine::KeyChangeHeld::for_test(),
            &ployz_core::JoinRestrictionSet {
                removed_keys: Vec::new(),
                removed_members: Vec::new(),
                floors: Default::default(),
            },
        )
        .unwrap();
    assert_eq!(cluster_network(store.record()), None);
    store.trust_members(Vec::new()).unwrap();
    store.complete_catch_up().unwrap();
    drop(store);
    let mut reopened = LocalMachineStore::open(dir.path()).unwrap();
    // Caught up but not yet in a verified Directory: no tunnel until its assignment lands.
    assert_eq!(cluster_network(reopened.record()), None);
    let own = reopened.record().machine().unwrap().clone();
    reopened.set_assignments_for_test(vec![own]);
    assert_eq!(
        cluster_network(reopened.record()),
        Some("10.210.0.0/16".parse().unwrap())
    );
}
