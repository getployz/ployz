use ployz_core::{SealingPublicKey, hpke_suite, recovery_copy};

use super::*;

fn cluster(seed: u8) -> ([u8; 32], SealingPublicKey) {
    let secret = [seed; 32];
    (
        secret,
        SealingPublicKey::from_bytes(hpke_suite::public_key(&secret)),
    )
}

fn copy_for(device_seed: &[u8; 32], organization: &str, key: &[u8; 32]) -> RecoveryCopy {
    let sealing = SealingPublicKey::from_bytes(hpke_suite::public_key(key));
    let recipient = DeviceRecipient::derive(device_seed, organization, &sealing).recipient();
    recovery_copy::copy(key, &sealing, &recipient).unwrap()
}

fn local(copy: RecoveryCopy) -> LocalCopy {
    LocalCopy {
        copy,
        declared_to: BTreeSet::new(),
    }
}

#[tokio::test]
async fn a_kept_copy_opens_to_the_identical_key_with_no_cloud() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let device = [3; 32];
    let (secret, sealing) = cluster(1);
    LocalCopies::beside(&config)
        .keep(sealing, local(copy_for(&device, NO_ORGANIZATION, &secret)))
        .unwrap();
    let (other, other_sealing) = cluster(2);
    LocalCopies::beside(&config)
        .keep(
            other_sealing,
            local(copy_for(&device, NO_ORGANIZATION, &other)),
        )
        .unwrap();

    let opened = opened_copy(&device, &config, sealing)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(*opened, secret);
    let file = ConfigDir::new(&config).sealing_key_copies();
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn a_copy_for_another_device_or_another_key_refuses() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let (secret, sealing) = cluster(1);
    let (_, awaited_elsewhere) = cluster(2);
    LocalCopies::beside(&config)
        .keep(sealing, local(copy_for(&[4; 32], NO_ORGANIZATION, &secret)))
        .unwrap();
    LocalCopies::beside(&config)
        .keep(
            awaited_elsewhere,
            local(copy_for(&[3; 32], NO_ORGANIZATION, &secret)),
        )
        .unwrap();

    for awaited in [sealing, awaited_elsewhere] {
        assert!(matches!(
            opened_copy(&[3; 32], &config, awaited).await,
            Err(CopyError::Unopenable)
        ));
    }
}

#[tokio::test]
async fn a_damaged_copies_file_refuses_and_a_missing_one_holds_nothing() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let (_, sealing) = cluster(1);

    assert!(
        opened_copy(&[3; 32], &config, sealing)
            .await
            .unwrap()
            .is_none()
    );

    std::fs::write(ConfigDir::new(&config).sealing_key_copies(), b"{\"half").unwrap();
    assert!(matches!(
        opened_copy(&[3; 32], &config, sealing).await,
        Err(CopyError::Damaged(_))
    ));
}

#[test]
fn a_copy_made_in_an_organization_still_opens() {
    let device = [3; 32];
    let (secret, sealing) = cluster(1);
    let copy = copy_for(&device, "org_1", &secret);

    assert!(open(&device, &[NO_ORGANIZATION], &copy, sealing).is_err());
    let opened = open(&device, &[NO_ORGANIZATION, "org_1"], &copy, sealing).unwrap();
    assert_eq!(*opened, secret);
}

fn server(sealing: Option<Sealing>, copies: Option<Vec<DeviceCode>>) -> MachineDetails {
    MachineDetails {
        id: ployz_core::MachineId::parse("a".repeat(32)).unwrap(),
        phase: ployz_core::LocalMachinePhase::Participating,
        machine: None,
        public_key: ployz_core::WireGuardPublicKey([1; 32]),
        advertised_endpoints: Vec::new(),
        rtts: Vec::new(),
        management_clients: Vec::new(),
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        passkeys: Vec::new(),
        grants: Vec::new(),
        founding: Default::default(),
        telemetry: None,
        storage: None,
        upgrade: None,
        sealing,
        token: None,
        recovery_holders: copies,
    }
}

fn code(seed: u8) -> DeviceCode {
    DeviceKey::from_bytes([seed; 32]).code()
}

#[test]
fn holders_count_servers_and_every_copy_once() {
    let (_, sealing) = cluster(1);
    let held = || {
        Some(Sealing::Held {
            public_key: sealing,
        })
    };

    let counted = holders(&[
        server(held(), Some(vec![code(1), code(2)])),
        server(held(), Some(vec![code(2)])),
        server(Some(Sealing::NeedsAccess), Some(vec![code(3)])),
    ]);

    assert_eq!(counted.servers, 2);
    assert_eq!(counted.copies, [code(1), code(2)].into_iter().collect());
    assert!(!counted.servers_only());
}

#[test]
fn only_servers_hold_the_key_unless_an_old_server_cant_say() {
    let (_, sealing) = cluster(1);
    let held = || {
        Some(Sealing::Held {
            public_key: sealing,
        })
    };

    assert!(
        holders(&[
            server(held(), Some(Vec::new())),
            server(held(), Some(Vec::new()))
        ])
        .servers_only()
    );
    assert!(!holders(&[server(held(), Some(Vec::new())), server(held(), None)]).servers_only());
    assert!(!holders(&[server(Some(Sealing::NeedsAccess), Some(Vec::new()))]).servers_only());
}

#[test]
fn a_server_that_lost_its_key_is_offered_every_copy_declared_to_it_and_no_other() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let (secret, sealing) = cluster(1);
    let (other, other_sealing) = cluster(2);
    let (third, third_sealing) = cluster(3);
    let machine = |hex: &str| MachineId::parse(hex.repeat(32)).unwrap();
    let declared = |copy, to: &str| LocalCopy {
        copy,
        declared_to: [machine(to)].into_iter().collect(),
    };
    let copies = LocalCopies::beside(&config);
    for (key, secret, to) in [
        (sealing, secret, "a"),
        (other_sealing, other, "b"),
        (third_sealing, third, "a"),
    ] {
        copies
            .keep(
                key,
                declared(copy_for(&[3; 32], NO_ORGANIZATION, &secret), to),
            )
            .unwrap();
    }

    let mut for_a = declared_to(&config, machine("a")).unwrap();
    for_a.sort();
    let mut both = vec![sealing, third_sealing];
    both.sort();
    assert_eq!(for_a, both);
    assert_eq!(
        declared_to(&config, machine("b")).unwrap(),
        vec![other_sealing]
    );
    assert!(declared_to(&config, machine("c")).unwrap().is_empty());
}

#[test]
fn a_copies_file_that_cant_be_read_is_never_overwritten() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let file = ConfigDir::new(&config).sealing_key_copies();
    std::fs::write(&file, b"{\"other cluster\": half").unwrap();
    let (secret, sealing) = cluster(1);

    let kept = LocalCopies::beside(&config)
        .keep(sealing, local(copy_for(&[3; 32], NO_ORGANIZATION, &secret)));

    assert!(matches!(kept, Err(CopyError::Damaged(_))));
    assert_eq!(std::fs::read(&file).unwrap(), b"{\"other cluster\": half");
}

fn signed_in(organization: &str) -> Credential {
    Credential::Device(
        serde_json::from_value(serde_json::json!({
            "cloud": "https://cloud.example",
            "token": "session-token",
            "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
            "organization": { "id": organization, "slug": "acme" },
        }))
        .unwrap(),
    )
}

#[tokio::test]
async fn a_server_cloud_picked_gets_a_copy_only_of_the_key_this_computer_pinned() {
    use crate::context::{Connection, ConnectionSource, SelectedConnections};
    use crate::sealing_pin::{Pin, Pins};
    use ployz_core::MachineName;
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};

    let (_, held) = cluster(1);
    let (_, chosen_by_cloud) = cluster(2);
    let row = serde_json::from_value(serde_json::json!({"machines": [
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing": held.to_string()},
    ]}))
    .unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(row, Scenario::default(), sockets.path(), None).unwrap();
    let client = |source| {
        let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
        crate::connect::connect_selected_with(
            SelectedConnections {
                source,
                connections: vec![Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
    };
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let pins = Pins::beside(&config);
    let pin = |public_key| Pin {
        public_key,
        server: MachineName::parse("edge").unwrap(),
    };
    let device = signed_in("org-a");
    let direct = client(ConnectionSource::Direct).await.unwrap();
    let from_cloud = client(ConnectionSource::Cloud).await.unwrap();

    assert!(vouched_for(None, &direct, &config, held).unwrap());
    assert!(!vouched_for(None, &from_cloud, &config, held).unwrap());
    assert!(!vouched_for(Some(&device), &from_cloud, &config, held).unwrap());
    pins.set("org-a", pin(chosen_by_cloud)).unwrap();
    assert!(!vouched_for(Some(&device), &from_cloud, &config, held).unwrap());
    pins.set("org-a", pin(held)).unwrap();
    assert!(vouched_for(Some(&device), &from_cloud, &config, held).unwrap());
    assert!(!vouched_for(Some(&signed_in("org-b")), &from_cloud, &config, held).unwrap());
}
