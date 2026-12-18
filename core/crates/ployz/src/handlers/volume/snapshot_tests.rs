use super::*;
use ployz_core::{
    BirthNonce, DockerVolumeName, Namespace, SealingPublicKey, SnapshotGuid, VolumeBirth,
    authority::{Signer, Timestamp},
};

fn server(letter: char) -> MachineId {
    MachineId::parse(letter.to_string().repeat(32)).unwrap()
}

fn staged(first_on: Option<MachineId>, restored: bool) -> Restoring {
    let namespace = Namespace::parse("app-production").unwrap();
    let name = ployz_store::VolumeName::parse("data-2").unwrap();
    Restoring {
        namespace: namespace.clone(),
        source: namespace.volume_name(&DockerVolumeName::parse("vol-data").unwrap()),
        source_birth: None,
        into: namespace.volume_name(&DockerVolumeName::parse("vol-data-2").unwrap()),
        birth: VolumeBirth {
            namespace,
            name: name.to_string(),
            made_at: Timestamp::from_millis(1_765_000_000_000).unwrap(),
            nonce: BirthNonce::from_bytes([3; 16]),
            adopts: None,
            first_on,
            restored,
        },
        name,
    }
}

/// The copy lands on the Server holding the snapshot, so a rollback signs only a restored
/// birth whose first writer is that Server: a pending restore staged before births named
/// one, or for a Server that no longer holds the writer, is refused, not signed.
#[test]
fn a_rollback_signs_only_a_restored_birth_starting_on_the_server_it_lands_on() {
    let signer = Signer::from_seed(&[7; 32]);
    let cluster = SealingPublicKey::from_bytes([5; 32]);
    let sign = |staged: &Restoring| {
        restore_step(
            &signer,
            cluster,
            staged,
            (server('1'), SnapshotGuid::new(7), 1_765_000_000),
        )
    };
    let step = sign(&staged(Some(server('1')), true))
        .unwrap()
        .open()
        .unwrap();
    assert_eq!(step.machine, server('1'));
    assert_eq!(step.birth.first_on, Some(server('1')));
    for (first_on, restored) in [
        (None, false),
        (Some(server('1')), false),
        (Some(server('2')), true),
    ] {
        let refused = sign(&staged(first_on, restored)).unwrap_err();
        assert_eq!(
            refused.report().code,
            RpcErrorCode::Conflict,
            "{first_on:?} {restored}"
        );
    }
}
