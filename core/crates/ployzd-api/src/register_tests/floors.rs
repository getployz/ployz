//! The floors an admitting Machine seals beside the Sealing Key to a joiner.

use ployz_core::{FORGET_VERSIONS_CAPABILITY, SET_CLUSTER_DOORS_CAPABILITY};

use super::*;
use ployzd_core::network::WireGuardPrivateKey;

#[tokio::test]
async fn a_join_always_receives_the_trust_and_floors_even_without_relayed_capabilities() {
    let (entry, _, _, data_dir) = participating().await;
    let service = forget_api(&entry).await;
    let joiner = WireGuardPrivateKey::generate();
    let mut cloud = request("joiner", joiner.public_key());
    cloud.capabilities = vec![SET_CLUSTER_DOORS_CAPABILITY.to_owned()];
    let registration = register_approved(&entry, &cloud).await.unwrap();
    let opened = SealingKey::open_join(&registration.sealing_key.unwrap(), &joiner).unwrap();
    assert!(opened.key == SealingKey::load(&data_dir).unwrap().unwrap());
    assert_eq!(opened.approval, registration.assigned_machine.join_approval);
    assert!(opened.floors.contains_key(&service));
    assert!(opened.trust.is_some());
    drop(entry);
    std::fs::remove_dir_all(data_dir).unwrap();
}

/// A forget can reach a Server after its admitting Server read the floors it answers the
/// join with, and before the joiner participates. The joiner takes it then, so a forget
/// that lists it never leaves it able to start what was forgotten.
#[tokio::test]
async fn a_server_still_joining_takes_a_forget() {
    use ployz_core::authority::{PayloadDigest, ServiceVersion, Signed, SignerKey, Timestamp};
    use ployz_core::{EnrollAs, EnrollRequest, ForgetOutcome, ForgetVersionsRequest};
    let (entry, _replicated, _founder, data_dir) = participating().await;
    forget_api(&entry).await;
    let join_dir = tempfile::tempdir().unwrap();
    let joiner = LocalMachine::new(
        RecordOwner::spawn(LocalMachineStore::open(join_dir.path()).unwrap()).unwrap(),
    )
    .with_empty_storage()
    .await;
    let mut joining = request("joiner", joiner.record().private_key().public_key());
    joining.machine_id = joiner.record().id();
    joining.capabilities = vec![
        SET_CLUSTER_DOORS_CAPABILITY.to_owned(),
        FORGET_VERSIONS_CAPABILITY.to_owned(),
        ployz_core::JOIN_TRUST_CAPABILITY.to_owned(),
    ];
    let registration = register_approved(&entry, &joining).await.unwrap();
    Box::pin(joiner.enroll(EnrollRequest {
        role: EnrollAs::Member {
            pin: ployzd_core::machine::test_support::pin_of(&registration),
            registration,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    }))
    .await
    .unwrap();
    assert_eq!(joiner.record().phase(), LocalMachinePhase::Joining);

    let signer = join_signer();
    let later = ServiceVersion {
        forget_older: true,
        cluster: SealingKey::load(&data_dir).unwrap().unwrap().public_key(),
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        service: ployz_core::ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::from_bytes([2; 32]),
        signed_at: Timestamp::now().plus(1_000),
        signer: SignerKey::Device(signer.public().into()),
        proposal: None,
        parent: None,
        from: None,
    };
    let forgot = joiner
        .forget_versions(ForgetVersionsRequest {
            versions: vec![Signed::sign(&later, &signer).unwrap()],
        })
        .await
        .unwrap();
    assert!(
        matches!(forgot.outcomes[..], [ForgetOutcome::Raised { .. }]),
        "{forgot:?}"
    );
    drop(entry);
    let _ = std::fs::remove_dir_all(data_dir);
}
