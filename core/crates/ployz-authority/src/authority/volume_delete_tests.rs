use super::*;
use crate::{
    DeviceKey,
    authority::{
        keys::{OwnPrompt, Signer},
        scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    },
};

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn here() -> MachineId {
    MachineId::parse("1".repeat(32)).unwrap()
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn volume(name: &str, inode: u64) -> VolumeCopyRef {
    VolumeCopyRef {
        name: DockerVolumeName::parse(name).unwrap(),
        incarnation: VolumeIncarnation::docker(1_000, 0, inode),
    }
}

fn trusted(passkey: &Authenticator) -> TrustedKeys {
    TrustedKeys::new(
        vec![DeviceKey::from(device().public())],
        vec![TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [],
    )
}

fn approval(volumes: &[VolumeCopyRef], signer: SignerKey) -> VolumeDeleteApproval {
    VolumeDeleteApproval::drafted(VolumeDeleteTerms {
        cluster: cluster(),
        machine: here(),
        volumes: volumes.to_vec(),
        issued_at: at(1_000),
        signer,
    })
}

fn by(signer: &Signer, volumes: &[VolumeCopyRef]) -> Signed<VolumeDeleteApproval> {
    let named = SignerKey::Device(signer.public().into());
    Signed::sign(&approval(volumes, named), signer).unwrap()
}

fn facts(trusted: &TrustedKeys) -> VolumeDeleteFacts<'_> {
    VolumeDeleteFacts {
        trusted,
        cluster: Some(cluster()),
        machine: here(),
        now: at(2_000),
    }
}

#[test]
fn a_passkey_or_device_approves_the_copies_it_names() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let (data, cache) = (volume("data", 1), volume("cache", 2));
    let named = [data, cache.clone()];
    let unsigned =
        Signed::unsigned(&approval(&named, SignerKey::Passkey(OwnPrompt::Passkey))).unwrap();
    let answer = passkey.answer(&Answer {
        challenge: &unsigned.challenge(),
        ..HONEST
    });
    assert_eq!(
        verify(&unsigned, &named, &facts(&trusted)),
        Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow
        })
    );
    assert_eq!(
        verify(&unsigned.answered(answer), &named, &facts(&trusted)),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
    assert_eq!(
        verify(&by(&device(), &named), &[cache], &facts(&trusted)),
        Ok(Approver::Signing(device().public())),
        "a delete run again asks only for what the first left"
    );
}

#[test]
fn an_approval_reaches_no_other_volume_copy_server_cluster_or_time() {
    let trusted = trusted(&Authenticator::es256(4));
    let data = volume("data", 1);
    let signed = by(&device(), std::slice::from_ref(&data));
    let mismatch = |field| Err(AuthorityRefusal::Mismatch { field });
    for asked in [
        vec![volume("other", 1)],
        vec![volume("data", 2)],
        vec![data.clone(), volume("other", 1)],
    ] {
        assert_eq!(
            verify(&signed, &asked, &facts(&trusted)),
            mismatch(MismatchField::DeletedVolumes),
            "{asked:?}"
        );
    }
    let asked = [data];
    let elsewhere = VolumeDeleteFacts {
        machine: MachineId::parse("5".repeat(32)).unwrap(),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, &asked, &elsewhere),
        mismatch(MismatchField::ThisMachine)
    );
    let other_cluster = VolumeDeleteFacts {
        cluster: Some(SealingPublicKey::from_bytes([8; 32])),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, &asked, &other_cluster),
        mismatch(MismatchField::Cluster)
    );
    let late = VolumeDeleteFacts {
        now: at(10_000_000),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, &asked, &late),
        Err(AuthorityRefusal::Expired)
    );
}

#[test]
fn an_unknown_key_or_a_ci_key_deletes_nothing_for_good() {
    let ci = Signer::from_seed(&[3; 32]);
    let grant = TrustedGrant {
        grant: Grant {
            key: ci.public(),
            kind: GrantKind::Ci,
            scope: KeyScope {
                caps: CapSet::ALL,
                places: KeyPlaces::Only(Vec::new()),
            },
            volumes: Vec::new(),
            name: None,
            issued_at: at(1),
        },
        approved_by: PasskeyApprover::Server,
    };
    let data = [volume("data", 1)];
    let signed = by(&ci, &data);
    let trusted = TrustedKeys::new(vec![DeviceKey::from(ci.public())], vec![], [grant]);
    assert!(matches!(
        verify(&signed, &data, &facts(&trusted)),
        Err(AuthorityRefusal::OutOfScope { .. })
    ));
    let unknown = TrustedKeys::new(vec![DeviceKey::from(device().public())], vec![], []);
    assert!(matches!(
        verify(&signed, &data, &facts(&unknown)),
        Err(AuthorityRefusal::UnknownKey { .. })
    ));
}
