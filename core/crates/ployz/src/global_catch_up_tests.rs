//! Tests for bounded Global catch-up.

use ployz_core::error_chain;

use ployz_core::{
    Ciphertext, ContainerObservation, ContainerRuntimeObservation, DeploymentLogId, MachineId,
    Placement, PrivateAccessSet, ResolvedUpdateConfig, ServiceMode, ServiceObservation,
};
use ployz_core::{CopyRotation, MachineFailure};

use super::*;
use crate::enrollment::catch_up::joined_catch_up_error;
use crate::global_fixtures::{
    global_service, grouped, machine, qualified, requested, running_on, service_id,
};

fn rotated(mut observed: ContainerObservation, rotation: CopyRotation) -> ContainerObservation {
    observed
        .try_update(|parts| parts.rotation = Some(rotation))
        .unwrap();
    observed
}

fn message(error: CatchUpError, joiner: &Machine) -> String {
    error_chain::row(&joined_catch_up_error(
        error,
        joiner,
        crate::cli::Rerun::plain,
    ))
}

async fn catch_up(client: &mut FakeCatchUpClient, joiner: &Machine) -> Result<(), CatchUpError> {
    catch_up_globals(
        client,
        joiner,
        &tokio_util::sync::CancellationToken::new(),
        |_| {},
    )
    .await
}

fn silent(machine: &Machine) -> MachineFailure<RpcError> {
    MachineFailure {
        machine_id: machine.id,
        error: RpcError::unanswered_target(
            ployz_core::RpcErrorCode::Unavailable,
            "target Machine RPC timed out".into(),
        ),
    }
}

/// The Ingress Proxy a founder runs.
fn ingress_on(founder: &Machine) -> ServiceObservation {
    global_service(
        QualifiedService::system_ingress(),
        'a',
        Placement::default(),
        running_on(founder, 'a'),
    )
}

// Catches catch-up refusing to plan while a Server it doesn't need is silent, as every
// joiner in a wave did when the others were still starting.
#[tokio::test(start_paused = true)]
async fn a_silent_server_does_not_hold_up_the_plan() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let busy = machine('e', "busy");
    let mut client = fake(&joiner, vec![ingress_on(&founder)]);
    client.servers = vec![joiner.clone(), founder.clone(), busy.clone()];
    client.failures = vec![silent(&busy)];

    catch_up(&mut client, &joiner).await.unwrap();

    assert_eq!(client.listings, 1, "nothing waits on the silent Server");
    assert_eq!(
        client.door_calls,
        [(service_id('a'), ClusterDoors::public())]
    );
}

// Catches a joiner minting its own Ingress Proxy id when only Servers without ingress
// answered, while the one that runs the Cluster's Ingress Proxy is silent.
#[tokio::test(start_paused = true)]
async fn catch_up_needs_an_answer_from_a_server_that_takes_ingress() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let mut plain = machine('e', "plain");
    plain.accepts_ingress = false;
    let mut client = fake(&joiner, Vec::new());
    client.servers = vec![joiner.clone(), founder.clone(), plain];
    client.names = ServerNames::listing([(founder.id, founder.name.clone())]);
    client.failures = vec![silent(&founder)];

    let message = message(catch_up(&mut client, &joiner).await.unwrap_err(), &joiner);

    assert!(
        message.contains("no other Server that takes web traffic answered"),
        "{message}"
    );
    assert!(
        message.contains("founder: target Machine RPC timed out"),
        "{message}"
    );
    assert!(client.door_calls.is_empty());
    assert_eq!(
        client.listings, OBSERVATION_ATTEMPTS,
        "a listing that lacks what the plan needs is retried within the run before it fails"
    );
}

#[tokio::test(start_paused = true)]
async fn a_listing_that_lacks_an_answer_is_retried_in_run() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let mut client = fake(&joiner, vec![ingress_on(&founder)]);
    client.servers = vec![joiner.clone(), founder.clone()];
    client.failures = vec![silent(&founder)];
    client.answer_on_relist = true;

    catch_up(&mut client, &joiner).await.unwrap();

    assert_eq!(client.listings, 2);
    assert_eq!(client.door_calls.len(), 1);
}

// Catches catch-up waiting on a registration that never ran a daemon, which holds nothing.
#[tokio::test(start_paused = true)]
async fn an_unarrived_registration_is_not_waited_on() {
    let joiner = machine('1', "joiner");
    let mut client = fake(&joiner, Vec::new());
    client.servers = vec![joiner.clone()];
    client.omissions = vec![machine('e', "claimed").id];

    catch_up(&mut client, &joiner).await.unwrap();
}

/// A newer Server's answer this ployz can't decode, as a Sealed `EnvValue` is to
/// ployz 0.3.3, asks for an update here rather than blaming connectivity.
#[tokio::test(start_paused = true)]
async fn unreadable_answer_asks_to_update_ployz_not_connectivity() {
    let joiner = machine('1', "joiner");
    let newer = machine('f', "newer");
    let down = machine('e', "down");
    let decode = serde_json::from_str::<String>(r#"{"sealed":"..."}"#).unwrap_err();
    let unreadable = crate::connect::rpc_error(crate::connect::ConnectError::Codec(
        ployz_core::CodecError::DecodeJson(decode),
    ));
    for omitted in [false, true] {
        let mut client = fake(&joiner, Vec::new());
        client.servers = vec![joiner.clone(), newer.clone(), down.clone()];
        client.names =
            ServerNames::listing([(newer.id, newer.name.clone()), (down.id, down.name.clone())]);
        client.failures = vec![MachineFailure {
            machine_id: newer.id,
            error: unreadable.clone(),
        }];
        if omitted {
            client.omissions = vec![down.id];
        } else {
            client.servers.retain(|server| server.id != down.id);
        }
        let message = message(catch_up(&mut client, &joiner).await.unwrap_err(), &joiner);
        assert!(
            message.contains("this ployz can't read newer's answer, so update ployz on this host"),
            "{message}"
        );
        assert_eq!(
            message.contains("restore peer connectivity"),
            omitted,
            "only an unanswering Server asks for connectivity: {message}"
        );
    }
}

/// The joiner as `server add` meets it: the entry it entered by, whose WireGuard sees the
/// joiner as `wireguard`, never hears its listing. The error's message.
async fn joiner_the_entry_sees(wireguard: Option<ployz_core::WireGuardObservation>) -> String {
    joiner_failing(
        wireguard,
        RpcError::unanswered_target(
            ployz_core::RpcErrorCode::Unavailable,
            "target Machine RPC timed out".into(),
        ),
    )
    .await
}

/// [`joiner_the_entry_sees`], with the joiner's listing failing with `error`.
async fn joiner_failing(
    wireguard: Option<ployz_core::WireGuardObservation>,
    error: RpcError,
) -> String {
    let entry = machine('f', "machine-1");
    let joiner = machine('1', "machine-4");
    let observed = |machine: &Machine| {
        ployz_core::MachineObservation::new(machine.clone(), ployz_core::MembershipObservation::Up)
    };
    let mut seen = observed(&joiner);
    seen.wireguard = wireguard;
    let mut client = fake(&joiner, Vec::new());
    client.names = ServerNames::listing([
        (entry.id, entry.name.clone()),
        (joiner.id, joiner.name.clone()),
    ]);
    client.servers = vec![entry.clone(), joiner.clone()];
    client.failures = vec![MachineFailure {
        machine_id: joiner.id,
        error,
    }];
    client.dead_links = crate::deploy::dead_links(&[observed(&entry), seen], Some(entry.id));
    message(catch_up(&mut client, &joiner).await.unwrap_err(), &joiner)
}

/// A joiner the entry's WireGuard has never handshaken with is named with that link and
/// what opens it, not a generic call to restore connectivity.
#[tokio::test(start_paused = true)]
async fn a_joiner_the_entry_never_handshook_with_names_the_link() {
    let message = joiner_the_entry_sees(Some(ployz_core::WireGuardObservation::Down {
        since_handshake_secs: None,
    }))
    .await;
    assert!(
        message.contains(
            "machine-1, the Server this command entered by, has never had a WireGuard handshake with machine-4"
        ),
        "{message}"
    );
    assert!(message.contains("UDP 51820"), "{message}");
    assert!(!message.contains("restore peer connectivity"), "{message}");
}

/// A silent joiner the entry's WireGuard sees up, or that an older entry says nothing
/// about, makes no claim about the link.
#[tokio::test(start_paused = true)]
async fn a_joiner_the_entry_sees_up_claims_no_link() {
    for wireguard in [Some(ployz_core::WireGuardObservation::Up), None] {
        let message = joiner_the_entry_sees(wireguard).await;
        assert!(message.contains("restore peer connectivity"), "{message}");
        assert!(!message.contains("WireGuard"), "{message}");
    }
}

/// A joiner that answered with an error was heard, so a link the entry sees down
/// doesn't explain it.
#[tokio::test(start_paused = true)]
async fn a_joiner_that_answered_with_an_error_is_not_blamed_on_the_link() {
    let message = joiner_failing(
        Some(ployz_core::WireGuardObservation::Down {
            since_handshake_secs: None,
        }),
        RpcError::unavailable("Docker is not running"),
    )
    .await;
    assert!(!message.contains("WireGuard"), "{message}");
}

#[tokio::test(start_paused = true)]
async fn the_ingress_proxy_is_set_once_through_its_doors() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let held = rotated(
        running_on(&founder, 'a'),
        CopyRotation::Held(DeploymentLogId::parse("dep-a").unwrap()),
    );
    let caddy = global_service(
        QualifiedService::system_ingress(),
        'a',
        Placement::default(),
        held,
    );
    let holder = grouped(
        QualifiedService::system_ingress_holder(),
        ployz_core::holder_service_spec("pause:1", ployz_core::IngressPorts::Public)
            .to_resolved(service_id('b'), ResolvedUpdateConfig::default())
            .expect("volume graph is scoped"),
        running_on(&founder, 'b'),
    );
    let mut client = fake(&joiner, vec![caddy, holder]);

    catch_up(&mut client, &joiner).await.unwrap();

    assert_eq!(
        client.door_calls,
        [(service_id('a'), ClusterDoors::public())],
        "one call, for the observed Caddy, covers both doors"
    );
}

// Catches a joiner with the ingress role going without an Ingress Proxy because no Server
// runs one yet.
#[tokio::test(start_paused = true)]
async fn a_joiner_with_the_role_gets_doors_when_no_server_runs_them() {
    let joiner = machine('1', "joiner");
    let mut client = fake(&joiner, Vec::new());

    catch_up(&mut client, &joiner).await.unwrap();

    assert_eq!(client.door_calls.len(), 1);

    let mut without_role = machine('2', "plain");
    without_role.accepts_ingress = false;
    let mut client = fake(&without_role, Vec::new());
    catch_up(&mut client, &without_role).await.unwrap();
    assert!(client.door_calls.is_empty());
}

fn cluster_on_the_tunnel(founder: &Machine) -> Vec<ServiceObservation> {
    let sealed = ployz_core::Ciphertext::from_bytes(vec![9; 48]);
    let spec = ployz_core::tunnel_service_spec("cloudflared:1", &sealed)
        .to_resolved(service_id('b'), ResolvedUpdateConfig::default())
        .expect("volume graph is scoped");
    vec![
        global_service(
            QualifiedService::system_ingress(),
            'a',
            Placement::default(),
            running_on(founder, 'a'),
        ),
        grouped(
            QualifiedService::system_tunnel(),
            spec,
            running_on(founder, 'c'),
        ),
    ]
}

// Catches catch-up sending the Tunnel Door to a joiner whose daemon predates it, which would
// answer UnsupportedDoors instead of the client naming the capability first.
#[tokio::test(start_paused = true)]
async fn a_joiner_whose_daemon_predates_the_tunnel_door_is_named_and_not_asked() {
    let founder = machine('f', "founder");
    let mut joiner = machine('1', "joiner");
    joiner.runtime.capabilities = [ployz_core::SET_INGRESS_DOORS_CAPABILITY.to_owned()].into();
    let mut client = fake(&joiner, cluster_on_the_tunnel(&founder));

    let error = catch_up(&mut client, &joiner).await.unwrap_err();

    assert!(client.door_calls.is_empty());
    assert!(
        message(error, &joiner).contains(ployz_core::SET_INGRESS_TUNNEL_CAPABILITY),
        "the refusal names the capability the joiner lacks"
    );
}

// Catches the capability check refusing a joiner that can open the Tunnel Door, or one whose
// row predates capabilities and so claims nothing.
#[tokio::test(start_paused = true)]
async fn a_joiner_that_can_open_the_tunnel_door_is_asked() {
    let founder = machine('f', "founder");
    for capabilities in [
        vec![
            ployz_core::SET_INGRESS_DOORS_CAPABILITY.to_owned(),
            ployz_core::SET_INGRESS_TUNNEL_CAPABILITY.to_owned(),
        ],
        Vec::new(),
    ] {
        let mut joiner = machine('1', "joiner");
        joiner.runtime.capabilities = capabilities.into_iter().collect();
        let mut client = fake(&joiner, cluster_on_the_tunnel(&founder));

        catch_up(&mut client, &joiner).await.unwrap();

        let [(_, asked)] = client.door_calls.as_slice() else {
            panic!("one call sets the doors: {:?}", client.door_calls);
        };
        assert!(asked.doors.has(ployz_core::IngressDoor::Tunnel));
    }
}

// Catches a joiner opening ports 80 and 443 on a Cluster founded closed, whose tunnel has
// not opened yet.
#[tokio::test(start_paused = true)]
async fn a_joiner_on_a_cluster_founded_closed_opens_no_door() {
    let founder = machine('f', "founder");
    let joiner = machine('1', "joiner");
    let holder = ployz_core::holder_service_spec("pause:1", ployz_core::IngressPorts::Closed)
        .to_resolved(service_id('d'), ResolvedUpdateConfig::default())
        .expect("volume graph is scoped");
    let cluster = vec![
        global_service(
            QualifiedService::system_ingress(),
            'a',
            Placement::default(),
            running_on(&founder, 'a'),
        ),
        grouped(
            QualifiedService::system_ingress_holder(),
            holder,
            running_on(&founder, 'e'),
        ),
    ];
    let mut client = fake(&joiner, cluster);

    catch_up(&mut client, &joiner).await.unwrap();

    let [(_, asked)] = client.door_calls.as_slice() else {
        panic!("one call sets the doors: {:?}", client.door_calls);
    };
    assert_eq!(asked.doors, ployz_core::IngressDoors::closed());
}

// Catches catch-up following the newest holder when the Cluster declares its Doors: a closed
// Cluster stays closed whatever its Servers last ran, and one declared Public opens.
#[tokio::test(start_paused = true)]
async fn a_joiner_follows_the_declared_doors_over_the_newest_holder() {
    let founder = machine('f', "founder");
    let joiner = machine('1', "joiner");
    let holder = |ports| {
        ployz_core::holder_service_spec("pause:1", ports)
            .to_resolved(service_id('d'), ResolvedUpdateConfig::default())
            .expect("volume graph is scoped")
    };
    let cluster = |ports| {
        vec![
            global_service(
                QualifiedService::system_ingress(),
                'a',
                Placement::default(),
                running_on(&founder, 'a'),
            ),
            grouped(
                QualifiedService::system_ingress_holder(),
                holder(ports),
                running_on(&founder, 'e'),
            ),
        ]
    };
    for (running, declared) in [
        (
            ployz_core::IngressPorts::Public,
            ployz_core::IngressDoors::closed(),
        ),
        (
            ployz_core::IngressPorts::Closed,
            ployz_core::IngressDoors::public(),
        ),
    ] {
        let mut client = fake(&joiner, cluster(running));
        client.declared = Some(declared.clone());
        catch_up(&mut client, &joiner).await.unwrap();
        let [(_, asked)] = client.door_calls.as_slice() else {
            panic!("one call sets the doors: {:?}", client.door_calls);
        };
        assert_eq!(asked.doors, declared);
    }
}

// Catches catch-up calling a Caddy that crashes after the daemon set it caught up.
#[tokio::test(start_paused = true)]
async fn a_caddy_that_is_not_running_after_its_doors_fails_catch_up() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let mut client = fake(
        &joiner,
        vec![global_service(
            QualifiedService::system_ingress(),
            'a',
            Placement::default(),
            running_on(&founder, 'a'),
        )],
    );
    let mut set = doors_on(&joiner);
    if let Some(proxy) = &mut set.proxy {
        proxy
            .now
            .try_update(|parts| parts.runtime = ContainerRuntimeObservation::Restarting)
            .unwrap();
    }
    client.doors_result = Ok(Some(set));

    let error = catch_up(&mut client, &joiner).await.unwrap_err();

    assert!(message(error, &joiner).contains("keeps crashing"));
}

// Catches the router reaching the ordinary copy path, which would run it on the joiner
// without its key file, or without any key at all.
#[tokio::test(start_paused = true)]
async fn a_joiner_gets_the_router_through_the_sealed_key_an_observed_one_carries() {
    let mut joiner = machine('1', "joiner");
    joiner.accepts_ingress = false;
    let founder = machine('f', "founder");
    let sealed = Ciphertext::from_bytes(vec![5; 48]);
    let mut client = fake(&joiner, vec![router_service(&founder, &sealed)]);

    catch_up(&mut client, &joiner).await.unwrap();

    assert_eq!(client.private_access_calls, [sealed]);
    assert!(client.door_calls.is_empty());
}

// Catches catch-up sending the router to a joiner whose daemon predates Private Access,
// which would answer an unknown route instead of the client naming the capability.
#[tokio::test(start_paused = true)]
async fn a_joiner_whose_daemon_predates_private_access_is_named_and_not_asked() {
    let founder = machine('f', "founder");
    let mut joiner = machine('1', "joiner");
    joiner.accepts_ingress = false;
    joiner.runtime.capabilities = [ployz_core::SET_INGRESS_DOORS_CAPABILITY.to_owned()].into();
    let mut client = fake(
        &joiner,
        vec![router_service(
            &founder,
            &Ciphertext::from_bytes(vec![5; 48]),
        )],
    );

    let error = catch_up(&mut client, &joiner).await.unwrap_err();

    assert!(client.private_access_calls.is_empty());
    assert!(
        message(error, &joiner).contains(ployz_core::SET_PRIVATE_ACCESS_CAPABILITY),
        "the refusal names the capability the joiner lacks"
    );
}

#[tokio::test(start_paused = true)]
async fn a_cluster_with_no_router_asks_the_joiner_for_none() {
    let mut joiner = machine('1', "joiner");
    joiner.accepts_ingress = false;
    let mut client = fake(&joiner, Vec::new());

    catch_up(&mut client, &joiner).await.unwrap();

    assert!(client.private_access_calls.is_empty());
}

// Catches a joiner that Tailscale refused counting as caught up.
#[tokio::test(start_paused = true)]
async fn a_router_tailscale_refused_fails_catch_up_and_names_the_way_to_retry() {
    let mut joiner = machine('1', "joiner");
    joiner.accepts_ingress = false;
    let founder = machine('f', "founder");
    let mut client = fake(
        &joiner,
        vec![router_service(
            &founder,
            &Ciphertext::from_bytes(vec![5; 48]),
        )],
    );
    client.private_access_result = Ok(PrivateAccessSet {
        failure: Some(ployz_core::PrivateAccessFailure {
            problem: ployz_core::PrivateAccessProblem::KeyRefused,
            detail: "invalid key".into(),
        }),
        ..router_on(&joiner)
    });

    let error = catch_up(&mut client, &joiner).await.unwrap_err();
    let failure = joined_catch_up_error(error, &joiner, crate::cli::Rerun::plain);
    let said = error_chain::row(&failure);

    assert!(said.contains("refused the auth key"), "{said}");
    assert!(!said.contains("redeploy"), "{said}");
    assert_eq!(
        failure.hints(),
        [crate::cli::retry_hint(
            "ployz private-access on --auth-key-stdin"
        )]
    );
}

// Catches catch-up copying a user Global from Compose before 0.1.2-beta.42, which no
// Machine admits, instead of naming it.
#[tokio::test(start_paused = true)]
async fn a_legacy_user_global_is_named_and_not_copied() {
    let mut joiner = machine('1', "joiner");
    joiner.accepts_ingress = false;
    let founder = machine('f', "founder");
    let api = qualified("app", "api");
    let mut client = fake(
        &joiner,
        vec![global_service(
            api.clone(),
            'b',
            Placement::default(),
            running_on(&founder, 'b'),
        )],
    );
    let mut legacy = Vec::new();
    catch_up_globals(
        &mut client,
        &joiner,
        &tokio_util::sync::CancellationToken::new(),
        |fact| {
            if let CatchUpFact::Legacy(services) = fact {
                legacy = services;
            }
        },
    )
    .await
    .unwrap();

    assert_eq!(legacy, [api]);
    assert!(client.door_calls.is_empty());
    assert!(client.private_access_calls.is_empty());
}

#[tokio::test(start_paused = true)]
async fn interruption_stops_before_the_next_global_and_reports_it_unresolved() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let mut client = fake(
        &joiner,
        vec![
            ingress_on(&founder),
            router_service(&founder, &Ciphertext::from_bytes(vec![5; 48])),
        ],
    );
    let cancel = tokio_util::sync::CancellationToken::new();
    let error = catch_up_globals(&mut client, &joiner, &cancel, |fact| {
        if let CatchUpFact::Running(_) = fact {
            cancel.cancel();
        }
    })
    .await
    .unwrap_err();

    assert!(error.cause.is_interrupted());
    assert_eq!(error.unresolved, [QualifiedService::system_tailscale()]);
    assert_eq!(client.door_calls.len(), 1);
    assert!(client.private_access_calls.is_empty());
}

fn answers(
    answered: &[(&Machine, Vec<ServiceObservation>)],
) -> ployz_core::PartialResult<Vec<ContainerObservation>, RpcError> {
    ployz_core::PartialResult {
        successes: answered
            .iter()
            .map(|(server, runs)| ployz_core::MachineSuccess {
                machine_id: server.id,
                value: flatten(runs),
            })
            .collect(),
        failures: Vec::new(),
        omissions: Vec::new(),
    }
}

const OFF: Option<ployz_core::PrivateAccessSetting> = Some(ployz_core::PrivateAccessSetting::Off);

#[test]
fn the_plan_waits_for_the_joiners_own_answer() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let servers = [joiner.clone(), founder.clone()];

    assert!(!planned(
        &answers(&[(&founder, vec![ingress_on(&founder)])]),
        &servers,
        &joiner.id,
        None,
        OFF,
    ));
    assert!(planned(
        &answers(&[
            (&joiner, Vec::new()),
            (&founder, vec![ingress_on(&founder)])
        ]),
        &servers,
        &joiner.id,
        None,
        OFF,
    ));
}

#[test]
fn the_plan_waits_for_an_ingress_server_that_shows_the_ingress_proxy() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let still_joining = machine('e', "still-joining");
    let servers = [joiner.clone(), founder.clone(), still_joining.clone()];

    assert!(!planned(
        &answers(&[(&joiner, Vec::new()), (&still_joining, Vec::new())]),
        &servers,
        &joiner.id,
        None,
        OFF,
    ));
    assert!(planned(
        &answers(&[
            (&joiner, Vec::new()),
            (&still_joining, Vec::new()),
            (&founder, vec![ingress_on(&founder)]),
        ]),
        &servers,
        &joiner.id,
        None,
        OFF,
    ));
}

#[test]
fn a_joiner_opening_a_declared_tunnel_door_waits_for_a_sealed_tunnel_token() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let tunneled = machine('e', "tunneled");
    let servers = [joiner.clone(), founder.clone(), tunneled.clone()];
    let declared = ployz_core::IngressDoors::both();

    assert!(!planned(
        &answers(&[
            (&joiner, Vec::new()),
            (&founder, vec![ingress_on(&founder)])
        ]),
        &servers,
        &joiner.id,
        Some(&declared),
        OFF,
    ));
    assert!(planned(
        &answers(&[
            (&joiner, Vec::new()),
            (&founder, vec![ingress_on(&founder)]),
            (&tunneled, cluster_on_the_tunnel(&tunneled)),
        ]),
        &servers,
        &joiner.id,
        Some(&declared),
        OFF,
    ));
}

#[test]
fn the_plan_waits_for_a_router_key_unless_private_access_is_recorded_off() {
    let joiner = machine('1', "joiner");
    let founder = machine('f', "founder");
    let servers = [joiner.clone(), founder.clone()];
    let without_router = answers(&[
        (&joiner, Vec::new()),
        (&founder, vec![ingress_on(&founder)]),
    ]);
    let with_router = answers(&[
        (&joiner, Vec::new()),
        (
            &founder,
            vec![
                ingress_on(&founder),
                router_service(&founder, &Ciphertext::from_bytes(vec![5; 48])),
            ],
        ),
    ]);
    let on = Some(ployz_core::PrivateAccessSetting::On);

    assert!(!planned(&without_router, &servers, &joiner.id, None, None));
    assert!(!planned(&without_router, &servers, &joiner.id, None, on));
    assert!(planned(&without_router, &servers, &joiner.id, None, OFF));
    assert!(planned(&with_router, &servers, &joiner.id, None, None));
}

struct FakeCatchUpClient {
    machine_id: MachineId,
    services: Vec<ServiceObservation>,
    door_calls: Vec<(ServiceId, ClusterDoors)>,
    doors_result: Result<Option<IngressDoorsSet>, RpcError>,
    private_access_calls: Vec<Ciphertext>,
    private_access_result: Result<PrivateAccessSet, RpcError>,
    /// The Servers the listing names besides Unarrived ones; none limits nothing.
    servers: Vec<Machine>,
    failures: Vec<MachineFailure<RpcError>>,
    omissions: Vec<MachineId>,
    names: ServerNames,
    declared: Option<ployz_core::IngressDoors>,
    dead_links: Vec<crate::deploy::DeadLink>,
    /// Every Server answers from the second listing on.
    answer_on_relist: bool,
    listings: u32,
}

fn fake(joiner: &Machine, services: Vec<ServiceObservation>) -> FakeCatchUpClient {
    FakeCatchUpClient {
        machine_id: joiner.id,
        services,
        door_calls: Vec::new(),
        doors_result: Ok(Some(doors_on(joiner))),
        private_access_calls: Vec::new(),
        private_access_result: Ok(router_on(joiner)),
        servers: Vec::new(),
        failures: Vec::new(),
        omissions: Vec::new(),
        names: ServerNames::default(),
        declared: None,
        dead_links: Vec::new(),
        answer_on_relist: false,
        listings: 0,
    }
}

/// The answer of a daemon that created the Private Access router on `machine`, running.
fn router_on(machine: &Machine) -> PrivateAccessSet {
    PrivateAccessSet {
        router: Some(ployz_core::DoorOutcome {
            now: running_on(machine, 'c'),
            change: ployz_core::DoorChange::Created,
        }),
        ..PrivateAccessSet::default()
    }
}

/// The router a Server runs, carrying `sealed` as its auth key.
fn router_service(server: &Machine, sealed: &Ciphertext) -> ServiceObservation {
    let identity = QualifiedService::system_tailscale();
    let mut spec = requested(ServiceMode::Global);
    spec.name = identity.name.clone();
    spec.container.labels =
        ployz_core::ContainerLabels::parse(std::collections::BTreeMap::from([(
            ployz_core::PRIVATE_ACCESS_KEY_LABEL.to_owned(),
            String::from(sealed.clone()),
        )]))
        .unwrap();
    grouped(
        identity,
        spec.to_resolved(service_id('c'), ResolvedUpdateConfig::default())
            .unwrap(),
        running_on(server, 'c'),
    )
}

/// The answer of a daemon that created the holder and Caddy on `machine`, both running.
fn doors_on(machine: &Machine) -> IngressDoorsSet {
    let created = |hex| ployz_core::DoorOutcome {
        now: running_on(machine, hex),
        change: ployz_core::DoorChange::Created,
    };
    IngressDoorsSet {
        holder: Some(created('d')),
        proxy: Some(created('e')),
        ..IngressDoorsSet::default()
    }
}

fn flatten(services: &[ServiceObservation]) -> Vec<ContainerObservation> {
    services
        .iter()
        .flat_map(ServiceObservation::members)
        .map(|container| container.as_observation().clone())
        .collect()
}

impl CatchUpClient for FakeCatchUpClient {
    async fn live_services_until_planned(
        &mut self,
        _joiner: &MachineId,
    ) -> Result<Observed, Failure> {
        self.listings += 1;
        let (failures, omissions) = if self.answer_on_relist && self.listings > 1 {
            (Vec::new(), Vec::new())
        } else {
            (self.failures.clone(), self.omissions.clone())
        };
        let silent = |id: &MachineId| {
            failures.iter().any(|failure| failure.machine_id == *id) || omissions.contains(id)
        };
        // The joiner's answer carries every observed Container; the other Servers that
        // answer carry none of their own.
        let mut successes = Vec::new();
        if !silent(&self.machine_id) {
            successes.push(ployz_core::MachineSuccess {
                machine_id: self.machine_id,
                value: flatten(&self.services),
            });
        }
        for server in &self.servers {
            if server.id != self.machine_id && !silent(&server.id) {
                successes.push(ployz_core::MachineSuccess {
                    machine_id: server.id,
                    value: Vec::new(),
                });
            }
        }
        Ok(Observed {
            live: Live {
                services: LiveServices {
                    containers: ployz_core::PartialResult {
                        successes,
                        failures,
                        omissions,
                    },
                },
                names: self.names.clone(),
            },
            servers: self.servers.clone(),
            declared: self.declared.clone(),
            dead_links: self.dead_links.clone(),
        })
    }

    async fn run_doors(
        &mut self,
        machine_id: &MachineId,
        proxy_service: ServiceId,
        doors: ClusterDoors,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<IngressDoorsSet>, RpcError> {
        assert_eq!(machine_id, &self.machine_id);
        self.door_calls.push((proxy_service, doors));
        self.doors_result.clone()
    }

    async fn run_private_access(
        &mut self,
        machine_id: &MachineId,
        sealed: Ciphertext,
    ) -> Result<PrivateAccessSet, RpcError> {
        assert_eq!(machine_id, &self.machine_id);
        self.private_access_calls.push(sealed);
        self.private_access_result.clone()
    }
}

#[path = "global_catch_up_rpc_tests.rs"]
mod rpc_tests;
