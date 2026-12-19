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

    let secret = [6; 32];
    let held = SealingPublicKey::from_bytes(hpke_suite::public_key(&secret));
    let (_, chosen_by_cloud) = cluster(2);
    let row = serde_json::from_value(serde_json::json!({"machines": [
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing_secret": ployz_core::hex::encode(&secret)},
    ]}))
    .unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(row, Scenario::default(), sockets.path(), None).unwrap();
    let from_cloud = || async {
        let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
        let mut client = crate::connect::connect_selected_with(
            SelectedConnections {
                source: ConnectionSource::Cloud,
                connections: vec![Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .unwrap();
        client.confirmed_sealing(Some(Sealing::Held { public_key: held }));
        client
    };
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    crate::device::key::store(&key::path(&config), &[5; 32]).unwrap();
    let copies = ConfigDir::new(&config).sealing_key_copies();
    let pins = Pins::beside(&config);
    let pin = |public_key| Pin {
        public_key,
        server: MachineName::parse("edge").unwrap(),
    };
    let device = signed_in("org-a");

    offer(None, &mut from_cloud().await, &config).await;
    offer(Some(&device), &mut from_cloud().await, &config).await;
    pins.set("org-a", pin(chosen_by_cloud)).unwrap();
    offer(Some(&device), &mut from_cloud().await, &config).await;
    assert!(
        !copies.exists(),
        "a Server Cloud picked made a copy of a key nothing vouched for"
    );

    pins.set("org-a", pin(held)).unwrap();
    offer(Some(&device), &mut from_cloud().await, &config).await;
    let kept = LocalCopies::beside(&config).read().unwrap();
    assert_eq!(kept.keys().copied().collect::<Vec<_>>(), vec![held]);
}

/// A Server at `server(..)`'s id that lost its key file and takes back only `good`, counting
/// every call it gets.
fn needs_access(
    socket: &Path,
    good: SealingPublicKey,
) -> (
    tokio::runtime::Runtime,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use ployz_core::{ContractDescription, RpcRequestBody, RpcResponse};
    let details = server(Some(Sealing::NeedsAccess), None);
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&calls);
    let runtime = crate::connect::test_support::unix_daemon_describing(
        socket,
        ContractDescription {
            attest: None,
            machine_id: details.id,
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: "fixture".into(),
            capabilities: Default::default(),
            sealing: Some(Sealing::NeedsAccess),
        },
        move |body| {
            let details = details.clone();
            let seen = std::sync::Arc::clone(&seen);
            async move {
                if let RpcRequestBody::Inspect(_) = body {
                    seen.lock().unwrap().push("inspect".to_owned());
                    return Ok(RpcResponse::from(details));
                }
                let RpcRequestBody::RecoverWithCopy(request) = body else {
                    panic!("unexpected request: {body:?}");
                };
                let awaited = request.statement.open().unwrap().sealing_key;
                seen.lock().unwrap().push(awaited.to_string());
                if awaited == good {
                    Ok(RpcResponse::from(ployz_core::SealingKeyRecovered {
                        public_key: good,
                    }))
                } else {
                    Err(tonic::Status::failed_precondition("another key"))
                }
            }
        },
    );
    (runtime, calls)
}

fn copies_declared_to_one_server(config: &Path) -> (SealingPublicKey, SealingPublicKey) {
    let device = [3; 32];
    crate::device::key::store(&key::path(config), &device).unwrap();
    let (one, one_key) = cluster(1);
    let (two, two_key) = cluster(2);
    let to = server(None, None).id;
    for (key, secret) in [(one_key, one), (two_key, two)] {
        LocalCopies::beside(config)
            .keep(
                key,
                LocalCopy {
                    copy: copy_for(&device, NO_ORGANIZATION, &secret),
                    declared_to: [to].into_iter().collect(),
                },
            )
            .unwrap();
    }
    if one_key < two_key {
        (one_key, two_key)
    } else {
        (two_key, one_key)
    }
}

#[test]
fn a_server_that_lost_its_key_takes_the_second_copy_declared_to_it_after_refusing_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let (tried_first, taken) = copies_declared_to_one_server(&config);
    let socket = dir.path().join("ployzd.sock");
    let (_daemon, calls) = needs_access(&socket, taken);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut client = runtime.block_on(crate::connect::test_support::unix_client(&socket));

    let recovered = runtime
        .block_on(recover_unless_ci(false, &mut client, &config))
        .unwrap();

    assert_eq!(recovered, Some(taken));
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "inspect".to_owned(),
            tried_first.to_string(),
            taken.to_string()
        ]
    );
}

#[test]
fn a_ci_key_recovers_nothing_and_asks_the_server_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let (_, taken) = copies_declared_to_one_server(&config);
    let socket = dir.path().join("ployzd.sock");
    let (_daemon, calls) = needs_access(&socket, taken);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut client = runtime.block_on(crate::connect::test_support::unix_client(&socket));
    let before = calls.lock().unwrap().len();

    let recovered = runtime
        .block_on(recover_unless_ci(true, &mut client, &config))
        .unwrap();

    assert_eq!(recovered, None);
    assert_eq!(calls.lock().unwrap().len(), before);
}
