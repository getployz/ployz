use super::*;
use crate::docker::{DoorFacts, NetnsId};
use ployz_core::{ContainerObservation, ServiceId};
use serde_json::json;

fn id(id: char) -> ContainerId {
    ContainerId::parse(id.to_string().repeat(64)).unwrap()
}

fn proxy_id() -> ServiceId {
    ServiceId::parse("c".repeat(32)).unwrap()
}

fn specs() -> DoorSpecs {
    DoorSpecs::public(proxy_id())
}

fn token() -> Ciphertext {
    Ciphertext::from_bytes(vec![7; 48])
}

fn tunnel_specs() -> DoorSpecs {
    DoorSpecs::new(proxy_id(), IngressPorts::Closed, Some(&token()))
}

fn pair() -> TunnelSpecs {
    tunnel_specs().tunnel.unwrap()
}

fn entry(
    id_char: char,
    door: Door,
    spec: &ResolvedServiceSpec,
    created_at: i64,
    runtime: serde_json::Value,
) -> DoorEntry {
    let observation: ContainerObservation = serde_json::from_value(json!({
        "container_id": id_char.to_string().repeat(64),
        "display_name": format!("{}-{id_char}", spec.name),
        "created_at_unix_nanos": created_at,
        "machine_id": "b".repeat(32),
        "namespace": "ployz-system",
        "kind": "service_container",
        "runtime": runtime,
        "resolved_spec": serde_json::to_value(spec).unwrap(),
    }))
    .unwrap();
    DoorEntry {
        facts: DoorFacts {
            id: id(id_char),
            door,
            created_at,
            runtime: observation.runtime.clone(),
            failed_start: false,
            joined_to: None,
            netns: None,
        },
        observation,
    }
}

fn running() -> serde_json::Value {
    json!({ "state": "running", "health": "healthy" })
}

fn created() -> serde_json::Value {
    json!({ "state": "created" })
}

fn joined(mut entry: DoorEntry, owner: char) -> DoorEntry {
    entry.facts.joined_to = Some(id(owner));
    entry
}

fn in_netns(mut entry: DoorEntry, ino: u64) -> DoorEntry {
    entry.facts.netns = Some(NetnsId::new(ino));
    entry
}

fn holder(id: char, runtime: serde_json::Value) -> DoorEntry {
    entry(id, Door::Holder, &specs().holder, 1, runtime)
}

fn closed_holder(id: char, runtime: serde_json::Value) -> DoorEntry {
    entry(id, Door::Holder, &tunnel_specs().holder, 1, runtime)
}

fn caddy(id: char, holder: char, runtime: serde_json::Value) -> DoorEntry {
    joined(entry(id, Door::Proxy, &specs().proxy, 2, runtime), holder)
}

fn origin(id: char, runtime: serde_json::Value) -> DoorEntry {
    entry(id, Door::TunnelOrigin, &pair().origin, 3, runtime)
}

fn tunnel(id: char, origin: char, runtime: serde_json::Value) -> DoorEntry {
    joined(
        entry(id, Door::Tunnel, &pair().connector, 4, runtime),
        origin,
    )
}

fn retiree(id: char, running: bool) -> Retiree {
    Retiree {
        id: self::id(id),
        running,
    }
}

fn tunnel_plan(origin: Step, connector: Step) -> Option<TunnelPlan> {
    Some(TunnelPlan { origin, connector })
}

fn stop_order(plan: &DoorPlan) -> Vec<ContainerId> {
    plan.retirees().map(|retiree| retiree.id).collect()
}

/// A Tunnel Door set that runs canonical, each pair in its own namespace.
fn tunnel_set() -> [DoorEntry; 4] {
    [
        in_netns(closed_holder('a', running()), 10),
        in_netns(caddy('b', 'a', running()), 10),
        in_netns(origin('e', running()), 20),
        in_netns(tunnel('c', 'e', running()), 20),
    ]
}

#[test]
fn opening_the_tunnel_door_replaces_the_public_holder_and_creates_the_pair() {
    let plan = plan_doors(
        &[holder('a', running()), caddy('b', 'a', running())],
        &tunnel_specs(),
    );
    assert_eq!(plan.holder, Step::Create(Some(id('a'))));
    assert_eq!(plan.proxy, Step::Create(Some(id('b'))));
    assert_eq!(
        plan.tunnel,
        tunnel_plan(Step::Create(None), Step::Create(None))
    );
    assert!(plan.retire_tunnels.is_empty());
    assert!(!plan.closes_tunnel());
    assert_eq!(stop_order(&plan), vec![id('b'), id('a')]);
}

// Catches a close that leaves the connector up, or stops an owner before the door in
// its network: the connector would keep serving or be stranded in a dead namespace.
#[test]
fn closing_the_tunnel_door_retires_each_joined_door_before_its_owner() {
    let plan = plan_doors(&tunnel_set(), &specs());
    assert_eq!(plan.tunnel, None);
    assert!(plan.closes_tunnel());
    assert_eq!(plan.retire_tunnels, vec![retiree('c', true)]);
    assert_eq!(
        stop_order(&plan),
        vec![id('c'), id('e'), id('b'), id('a')],
        "the connector stops before its origin, and the Caddy before its holder"
    );
    let closed = plan_doors(
        &tunnel_set(),
        &DoorSpecs::new(proxy_id(), IngressPorts::Closed, None),
    );
    assert!(closed.closes_tunnel());
    assert_eq!(
        closed.holder,
        Step::Keep(id('a')),
        "closing everything keeps the holder"
    );
    assert_eq!(stop_order(&closed), vec![id('c'), id('e')]);
}

// Catches a rerun that touches a running set, and a renewed token kept on the old
// connector: the new token would never reach Cloudflare.
#[test]
fn a_running_tunnel_set_is_left_alone_and_a_new_token_replaces_the_connector() {
    let plan = plan_doors(&tunnel_set(), &tunnel_specs());
    assert_eq!(plan.holder, Step::Keep(id('a')));
    assert_eq!(plan.proxy, Step::Keep(id('b')));
    assert_eq!(
        plan.tunnel,
        tunnel_plan(Step::Keep(id('e')), Step::Keep(id('c')))
    );
    assert_eq!(plan.retirees().count(), 0);

    let other = Ciphertext::from_bytes(vec![8; 48]);
    let renewed = DoorSpecs::new(proxy_id(), IngressPorts::Closed, Some(&other));
    let plan = plan_doors(&tunnel_set(), &renewed);
    assert_eq!(
        plan.tunnel,
        tunnel_plan(Step::Keep(id('e')), Step::Create(Some(id('c'))))
    );
    assert_eq!(plan.retire_tunnels, vec![retiree('c', true)]);
    assert!(!plan.closes_tunnel(), "a renewal is not a close");
}

#[test]
fn a_connector_left_by_a_restarted_origin_rejoins_it() {
    let mut set = tunnel_set();
    set[2] = in_netns(origin('e', running()), 21);
    assert_eq!(
        plan_doors(&set, &tunnel_specs()).tunnel,
        tunnel_plan(Step::Keep(id('e')), Step::Rejoin(id('c')))
    );
    let rebooted = [
        in_netns(closed_holder('a', running()), 10),
        in_netns(caddy('b', 'a', running()), 10),
        origin('e', created()),
        tunnel('c', 'e', created()),
    ];
    assert_eq!(
        plan_doors(&rebooted, &tunnel_specs()).tunnel,
        tunnel_plan(Step::Start(id('e')), Step::Start(id('c'))),
        "after a reboot the origin starts, then the connector in its new network"
    );
}

#[test]
fn a_stopped_pair_is_started_and_a_caddy_in_an_old_network_rejoins() {
    let plan = plan_doors(
        &[holder('a', created()), caddy('b', 'a', created())],
        &specs(),
    );
    assert_eq!(plan.holder, Step::Start(id('a')));
    assert_eq!(plan.proxy, Step::Start(id('b')));
    let plan = plan_doors(
        &[holder('a', created()), caddy('b', 'a', running())],
        &specs(),
    );
    assert_eq!(plan.proxy, Step::Rejoin(id('b')));
    let plan = plan_doors(
        &[
            in_netns(holder('a', running()), 10),
            in_netns(caddy('b', 'a', running()), 11),
        ],
        &specs(),
    );
    assert_eq!(plan.proxy, Step::Rejoin(id('b')));
}

#[test]
fn a_pin_change_replaces_the_holder_and_every_caddy_and_a_dead_door_is_retired() {
    let mut old = specs();
    old.holder.container.image = "registry.k8s.io/pause:3.9".into();
    let plan = plan_doors(
        &[
            entry('a', Door::Holder, &old.holder, 1, running()),
            caddy('b', 'a', running()),
        ],
        &specs(),
    );
    assert_eq!(plan.holder, Step::Create(Some(id('a'))));
    assert_eq!(plan.proxy, Step::Create(Some(id('b'))));
    assert_eq!(stop_order(&plan), vec![id('b'), id('a')]);

    let plan = plan_doors(
        &[
            holder('a', json!({ "state": "dead" })),
            caddy('b', 'a', created()),
        ],
        &specs(),
    );
    assert_eq!(plan.holder, Step::Create(Some(id('a'))));
    assert_eq!(
        plan.retire_owners,
        vec![retiree('b', false), retiree('a', false)]
    );
}

// Catches a refusal that lets a conflict, a withdrawal or a disputed Server open a Door,
// or one that blocks closing them.
#[test]
fn only_a_routable_server_with_a_live_declaration_opens_a_door() {
    let open = [
        IngressDoors::public(),
        IngressDoors::tunnel(),
        IngressDoors::both(),
    ];
    for doors in &open {
        let declared = DoorsDeclared::Set(IngressDoors::both());
        let held = IngressDoors::closed();
        assert!(
            admit_change(doors, &held, &declared, true).is_ok(),
            "{doors:?}"
        );
        assert!(
            admit_change(doors, &held, &declared, false).is_err(),
            "{doors:?}"
        );
        for declared in [DoorsDeclared::Cleared, DoorsDeclared::Unreadable] {
            assert!(
                admit_change(doors, doors, &declared, true).is_err(),
                "{doors:?} {declared:?}"
            );
        }
    }
    for declared in [
        DoorsDeclared::Missing,
        DoorsDeclared::Cleared,
        DoorsDeclared::Unreadable,
        DoorsDeclared::Set(IngressDoors::public()),
    ] {
        let closed = IngressDoors::closed();
        assert!(admit_change(&closed, &IngressDoors::both(), &declared, false).is_ok());
    }
    let unknown = IngressDoors([IngressDoor::Unrecognized].into());
    assert!(matches!(
        admit_change(&unknown, &unknown, &DoorsDeclared::Missing, true),
        Err(Error::UnsupportedDoors)
    ));
}

// Catches a delayed or concurrent request that opens a Door the newer declaration
// dropped, and a refusal that breaks the switch through both Doors or a founding.
#[test]
fn a_request_opens_only_a_door_the_declaration_names_or_this_server_holds() {
    use DoorsDeclared::{Missing, Set};
    use IngressDoor::{Public, Tunnel};
    let (p, t, b, c) = (
        IngressDoors::public,
        IngressDoors::tunnel,
        IngressDoors::both,
        IngressDoors::closed,
    );
    // (asked, held open here, declared, answer)
    let cases = [
        // The switch to the Tunnel Door keeps the held Public Door beside it, then closes it.
        (b(), p(), Set(t()), Ok(())),
        (t(), b(), Set(t()), Ok(())),
        // A Server that never held the Public Door gets no host ports from that step.
        (b(), c(), Set(t()), Err(Public)),
        // A late request after the Cluster moved to the other Door.
        (p(), c(), Set(t()), Err(Public)),
        (p(), t(), Set(t()), Err(Public)),
        (t(), p(), Set(p()), Err(Tunnel)),
        (b(), p(), Set(p()), Err(Tunnel)),
        (p(), c(), Set(c()), Err(Public)),
        // A Cluster founded open declares nothing; the Tunnel Door is always declared first.
        (p(), c(), Missing, Ok(())),
        (t(), c(), Missing, Err(Tunnel)),
        (b(), p(), Missing, Err(Tunnel)),
    ];
    for (doors, held, declared, expected) in cases {
        let admitted = match admit_change(&doors, &held, &declared, true) {
            Ok(()) => Ok(()),
            Err(Error::DoorNotDeclared(door)) => Err(door),
            Err(other) => panic!("{doors:?} {held:?} {declared:?}: {other}"),
        };
        assert_eq!(
            admitted, expected,
            "{doors:?} held {held:?} under {declared:?}"
        );
    }
}

#[test]
fn the_doors_held_open_are_read_from_the_inventory() {
    assert_eq!(doors_open(&[], false), IngressDoors::closed());
    let public = [holder('a', created()), caddy('b', 'a', created())];
    assert_eq!(doors_open(&public, false), IngressDoors::public());
    assert_eq!(doors_open(&tunnel_set(), false), IngressDoors::tunnel());
    assert_eq!(
        doors_open(&tunnel_set(), true),
        IngressDoors::closed(),
        "a connector this Server closed holds nothing open"
    );
    let mut both = tunnel_set();
    both[0] = in_netns(holder('a', running()), 10);
    assert_eq!(doors_open(&both, false), IngressDoors::both());
}

#[test]
fn only_a_public_only_declaration_admits_a_client_that_knows_no_other_door() {
    assert!(DoorsDeclared::Set(IngressDoors::public()).public_follows());
    for declared in [
        DoorsDeclared::Missing,
        DoorsDeclared::Cleared,
        DoorsDeclared::Unreadable,
        DoorsDeclared::Set(IngressDoors::closed()),
        DoorsDeclared::Set(IngressDoors::tunnel()),
        DoorsDeclared::Set(IngressDoors::both()),
    ] {
        assert!(!declared.public_follows(), "{declared:?}");
    }
}

// Catches a restart that reopens a Tunnel Door the Cluster withdrew, or that this Server
// closed and could not yet remove, and one that drops a declared connector.
#[test]
fn a_restart_brings_back_only_a_declared_connector() {
    let tunnel_open = DoorsDeclared::Set(IngressDoors::tunnel());
    let held = restore_target(&tunnel_set(), false, &tunnel_open, true).unwrap();
    assert_eq!(held.specs, tunnel_specs());
    assert_eq!(held.sealed, Some(token()));

    for withdrawn in [
        DoorsDeclared::Missing,
        DoorsDeclared::Cleared,
        DoorsDeclared::Unreadable,
        DoorsDeclared::Set(IngressDoors::closed()),
        DoorsDeclared::Set(IngressDoors::public()),
    ] {
        assert_eq!(
            restore_target(&tunnel_set(), false, &withdrawn, true),
            None,
            "{withdrawn:?}"
        );
    }
    assert_eq!(
        restore_target(&tunnel_set(), false, &tunnel_open, false),
        None,
        "a disputed Server leaves it at rest"
    );

    let closed_here = restore_target(&tunnel_set(), true, &tunnel_open, true).unwrap();
    assert_eq!(
        closed_here.specs,
        DoorSpecs::new(proxy_id(), IngressPorts::Closed, None),
        "a connector this Server closed is not held, so placing retires it"
    );
    assert_eq!(closed_here.sealed, None);
}

#[test]
fn a_restart_places_what_the_server_held_or_nothing() {
    let public = DoorsDeclared::Set(IngressDoors::public());
    assert_eq!(restore_target(&[], false, &public, true), None);
    assert_eq!(
        restore_target(&[holder('a', running())], false, &public, true),
        None,
        "a holder with no Caddy joined to it is not a set of doors"
    );
    let held = restore_target(
        &[holder('a', created()), caddy('b', 'a', created())],
        false,
        &DoorsDeclared::Missing,
        true,
    )
    .unwrap();
    assert_eq!(
        held.specs,
        specs(),
        "a Cluster founded open declares nothing and keeps its Public Door"
    );
    let mut tokenless = pair().connector;
    tokenless.container.labels = Default::default();
    let mut unreadable = tunnel_set();
    unreadable[3] = joined(entry('c', Door::Tunnel, &tokenless, 4, running()), 'e');
    assert_eq!(
        restore_target(
            &unreadable,
            false,
            &DoorsDeclared::Set(IngressDoors::tunnel()),
            true
        ),
        None,
        "a connector with no readable token is left as it is"
    );
}

// Catches a restart that lets Docker publish host ports the Cluster no longer declares,
// and one that drops ports or a connector it does.
#[test]
fn a_restart_closes_held_host_ports_the_declaration_does_not_open() {
    let public = [holder('a', created()), caddy('b', 'a', created())];
    let mut both = tunnel_set();
    both[0] = in_netns(holder('a', running()), 10);

    let tunnel_only = DoorsDeclared::Set(IngressDoors::tunnel());
    let narrowed = restore_target(&both, false, &tunnel_only, true).unwrap();
    assert_eq!(
        narrowed.specs,
        tunnel_specs(),
        "the connector stays and the ports close"
    );
    assert_eq!(narrowed.sealed, Some(token()));
    let closed = DoorSpecs::new(proxy_id(), IngressPorts::Closed, None);
    for withdrawn in [
        tunnel_only,
        DoorsDeclared::Cleared,
        DoorsDeclared::Unreadable,
        DoorsDeclared::Set(IngressDoors::closed()),
    ] {
        let held = restore_target(&public, false, &withdrawn, true).unwrap();
        assert_eq!(held.specs, closed, "{withdrawn:?}");
    }

    for declared in [
        DoorsDeclared::Set(IngressDoors::public()),
        DoorsDeclared::Set(IngressDoors::both()),
    ] {
        let held = restore_target(&public, false, &declared, true).unwrap();
        assert_eq!(held.specs, specs(), "{declared:?}");
    }
    let held = restore_target(
        &both,
        false,
        &DoorsDeclared::Set(IngressDoors::both()),
        true,
    );
    assert_eq!(
        held.unwrap().specs,
        DoorSpecs::new(proxy_id(), IngressPorts::Public, Some(&token()))
    );
}
