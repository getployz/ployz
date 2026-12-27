use serde_json::json;

use super::*;
use crate::patch::tests::{OLD, id, image, name, namespace, sealed, spec, text, var};
use crate::patch::{Change, Edit};
use crate::{ContainerObservation, ContainerRuntimeObservation, CopyRotation, HealthObservation};
use crate::{PruneScope, ResolvedServiceSpec, ResolvedUpdateConfig, ServiceId};

const NEW_PIN: &str =
    "nginx:1.29-alpine@sha256:2222222222222222222222222222222222222222222222222222222222222222";

fn running(service: ServiceId, spec: &RequestedServiceSpec) -> ResolvedServiceSpec {
    spec.to_resolved(service, ResolvedUpdateConfig::default())
        .unwrap()
}

fn web() -> RequestedServiceSpec {
    let mut web = spec("web", OLD);
    web.container.environment.insert("SECRET".into(), sealed(9));
    web
}

fn edited(edits: Vec<Edit>) -> Patch {
    let mut patch = Patch::empty(namespace());
    for edit in edits {
        patch.stage(id('a'), name("web"), edit);
    }
    patch
}

/// A Cluster whose every copy serves.
fn base(specs: &[ResolvedServiceSpec]) -> Base {
    let copies: Vec<_> = specs
        .iter()
        .map(|spec| copy(spec, serving(), None))
        .collect();
    Base::of(specs, true).observing(&copies)
}

fn serving() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    }
}

fn copy(
    spec: &ResolvedServiceSpec,
    runtime: ContainerRuntimeObservation,
    rotation: Option<CopyRotation>,
) -> ContainerObservation {
    crate::ContainerObservationParts {
        rotation,
        r#gen: None,
        container_id: crate::ContainerId::parse("c".repeat(64)).unwrap(),
        display_name: "web".into(),
        created_at_unix_nanos: 0,
        machine_id: crate::MachineId::parse("1".repeat(32)).unwrap(),
        namespace: namespace(),
        kind: crate::ContainerKind::ServiceContainer,
        runtime,
        effective_healthcheck: None,
        resolved_spec: spec.clone(),
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    }
    .try_into()
    .unwrap()
}

fn bump() -> Patch {
    edited(vec![
        image(OLD, "nginx:1.29-alpine"),
        var("LOG_LEVEL", None, text("debug")),
        var("TOKEN", None, Some(sealed(7))),
    ])
}

fn only(overlay: &Overlay) -> &Target {
    let [target] = overlay.targets.as_slice() else {
        panic!("one target: {overlay:?}");
    };
    target
}

fn kinds(overlay: &Overlay) -> Vec<&ConflictKind> {
    overlay
        .conflicts
        .iter()
        .map(|conflict| &conflict.kind)
        .collect()
}

#[test]
fn edits_land_on_what_runs_and_keep_every_other_sealed_value() {
    let overlay = overlay(&bump(), &base(&[running(id('a'), &web())]));
    assert_eq!(kinds(&overlay), Vec::<&ConflictKind>::new());
    let [target] = overlay.targets.as_slice() else {
        panic!("one target");
    };
    let environment = &target.spec.container.environment;
    assert_eq!(target.service_id, Some(id('a')));
    assert_eq!(target.spec.container.image, "nginx:1.29-alpine");
    assert_eq!(environment.get("LOG_LEVEL"), text("debug").as_ref());
    assert_eq!(environment.get("TOKEN"), Some(&sealed(7)));
    assert_eq!(environment.get("SECRET"), Some(&sealed(9)));
    assert!(!target.settled);
}

/// The dashboard signs a landed spec after it crossed WASM as JSON. An edit there keeps the data
/// the Service mounts, as the CLI's does.
#[test]
fn an_edit_sent_as_json_keeps_the_volume_the_service_runs_on() {
    for kind in ["ordinary", "provisioned"] {
        let mut db = serde_json::to_value(web()).unwrap();
        db["volumes"] = json!([{"reference": "data", "source": {
            "kind": kind, "name": "data", "maximum_bytes": 1024, "driver": {"name": "local", "options": {}}, "labels": {},
        }}]);
        db["mounts"] = json!([{"volume": "data", "target": "/data"}]);
        let mut db: RequestedServiceSpec = serde_json::from_value(db).unwrap();
        db.mount_graph = db.mount_graph.scope_to_namespace(&namespace()).unwrap();
        let overlay = overlay(&bump(), &base(&[running(id('a'), &db)]));
        let sent = serde_json::to_value(only(&overlay)).unwrap();
        let sent: RequestedServiceSpec = serde_json::from_value(sent["spec"].clone()).unwrap();
        let mounts = sent.mount_graph.scope_to_namespace(&namespace()).unwrap();
        assert_eq!(
            mounts.volume_graph().volumes()[0]
                .source
                .docker_volume_name(),
            db.volume_graph().volumes()[0].source.docker_volume_name(),
            "{kind}"
        );
    }
}

#[test]
fn a_base_someone_moved_is_a_conflict_not_an_overwrite() {
    let mut moved = web();
    moved.container.image = "nginx:1.30-alpine".into();
    let overlay = overlay(&bump(), &base(&[running(id('a'), &moved)]));
    assert_eq!(
        kinds(&overlay),
        [&ConflictKind::Moved {
            field: Field::Image
        }]
    );
    assert!(overlay.targets.is_empty());
    assert!(
        overlay
            .intent(
                &base(&[]),
                &BTreeSet::new(),
                namespace(),
                PlanOptions::default()
            )
            .is_err()
    );
}

#[test]
fn landing_on_its_own_result_settles_every_target() {
    let first = overlay(&bump(), &base(&[running(id('a'), &web())]));
    let mut deployed = only(&first).spec.clone();
    deployed.container.image = NEW_PIN.into();
    let again = overlay(&bump(), &base(&vec![running(id('a'), &deployed); 2]));
    assert_eq!(kinds(&again), Vec::<&ConflictKind>::new());
    assert_eq!(only(&again).spec, deployed);
    assert!(only(&again).settled);
}

#[test]
fn a_killed_rollout_finishes_on_the_pin_it_started() {
    let first = overlay(&bump(), &base(&[running(id('a'), &web())]));
    let mut deployed = only(&first).spec.clone();
    deployed.container.image = NEW_PIN.into();
    let half = [running(id('a'), &web()), running(id('a'), &deployed)];
    let again = overlay(&bump(), &base(&half));
    assert_eq!(kinds(&again), Vec::<&ConflictKind>::new());
    assert_eq!(only(&again).spec, deployed);
    assert!(!only(&again).settled);
}

#[test]
fn copies_that_differ_beyond_the_patch_are_mixed() {
    let mut other = web();
    other.container.command = vec!["serve".into()];
    let mixed = [running(id('a'), &web()), running(id('a'), &other)];
    let overlay = overlay(&bump(), &base(&mixed));
    assert_eq!(kinds(&overlay), [&ConflictKind::Mixed { versions: 2 }]);
    assert!(overlay.targets.is_empty());
}

#[test]
fn an_edited_service_nobody_runs_is_gone_or_unread() {
    let elsewhere = [running(id('c'), &spec("api", OLD))];
    assert_eq!(
        kinds(&overlay(&bump(), &base(&elsewhere))),
        [&ConflictKind::Gone]
    );
    assert_eq!(
        kinds(&overlay(&bump(), &Base::of(&elsewhere, false))),
        [&ConflictKind::Unread]
    );
}

#[test]
fn a_removal_names_the_running_service_and_skips_one_already_gone() {
    let mut patch = Patch::empty(namespace());
    patch.remove(id('a'), name("web"));
    patch.remove(id('b'), name("cron"));
    let overlay = overlay(&patch, &base(&[running(id('a'), &web())]));
    assert_eq!(overlay.removals, [name("web")]);
    assert!(overlay.conflicts.is_empty());
}

#[test]
fn a_new_service_starts_once_and_then_settles_on_its_pin() {
    let mut patch = Patch::empty(namespace());
    patch.put_new(spec("worker", "nginx:1.29-alpine"));
    let fresh = overlay(&patch, &base(&[]));
    assert_eq!(only(&fresh).service_id, None);

    let started = spec("worker", NEW_PIN);
    let again = overlay(&patch, &base(&vec![running(id('d'), &started); 2]));
    assert_eq!(kinds(&again), Vec::<&ConflictKind>::new());
    assert_eq!(only(&again).service_id, Some(id('d')));
    assert_eq!(only(&again).spec, started);
    assert!(only(&again).settled);

    let other = spec("worker", "redis:8");
    let taken = overlay(&patch, &base(&[running(id('d'), &other)]));
    assert_eq!(kinds(&taken), [&ConflictKind::Taken]);

    patch.remove(id('d'), name("worker"));
    let replaced = overlay(&patch, &base(&[running(id('d'), &started)]));
    assert_eq!(kinds(&replaced), [&ConflictKind::Taken]);
}

/// What a Patch doesn't name rides along unselected: the planner reads a pre-start
/// snapshot's or a dependency's Service from the target, and changes none of it. One to tidy
/// is selected as it runs.
#[test]
fn a_patch_deploys_only_what_it_names_and_what_it_tidies() {
    let mut patch = bump();
    patch.remove(id('b'), name("cron"));
    let specs = [
        running(id('a'), &web()),
        running(id('b'), &spec("cron", OLD)),
        running(id('c'), &spec("db", OLD)),
        running(id('d'), &spec("cache", OLD)),
    ];
    let base = base(&specs);
    let intent = overlay(&patch, &base)
        .intent(
            &base,
            &BTreeSet::from([id('a'), id('c')]),
            namespace(),
            PlanOptions::default(),
        )
        .unwrap()
        .unwrap();
    let selected: Vec<_> = (intent.options.selected.iter())
        .map(|attempt| attempt.name.clone())
        .collect();
    assert_eq!(selected, [name("cron"), name("db"), name("web")]);
    assert_eq!(intent.options.tidied, BTreeSet::from([name("db")]));
    assert!(intent.options.removals.contains(&name("cron")));
    assert_eq!(intent.options.prune, PruneScope::Removals);
    let target: Vec<_> = intent.target.iter().map(|spec| spec.name.clone()).collect();
    assert_eq!(target, [name("web"), name("db"), name("cache")]);
}

#[test]
fn an_empty_overlay_never_becomes_a_deploy() {
    let empty = overlay(
        &Patch::empty(namespace()),
        &base(&[running(id('a'), &web())]),
    );
    assert_eq!(
        empty.intent(
            &base(&[]),
            &BTreeSet::new(),
            namespace(),
            PlanOptions::default()
        ),
        Ok(None)
    );
}

/// A Server that didn't answer may run a draft's name already, as after a killed Deploy
/// started it there: starting it again would make a second Service under a new ID.
#[test]
fn a_draft_no_answering_server_runs_is_unread_when_one_did_not_answer() {
    let mut patch = Patch::empty(namespace());
    patch.put_new(spec("worker", "nginx:1.29-alpine"));
    let landed = overlay(&patch, &Base::of(&[running(id('a'), &web())], false));
    assert_eq!(kinds(&landed), [&ConflictKind::Unread]);
    assert!(landed.targets.is_empty());
}

/// Update settings reach a Server only with a new copy, so a Patch changing nothing else
/// would show pending forever while every Deploy of it does nothing.
#[test]
fn an_update_only_edit_is_refused_until_a_change_starts_a_copy() {
    let running = [running(id('a'), &web())];
    let from = running[0].to_requested().update;
    let order = Edit::Update(crate::patch::Change {
        to: crate::UpdateConfig {
            order: Some(crate::UpdateOrder::StopFirst),
            ..from.clone()
        },
        from,
    });
    let alone = overlay(&edited(vec![order.clone()]), &base(&running));
    assert_eq!(kinds(&alone), [&ConflictKind::UpdateOnly]);
    let with_image = overlay(
        &edited(vec![order, image(OLD, "nginx:1.29-alpine")]),
        &base(&running),
    );
    assert_eq!(kinds(&with_image), Vec::<&ConflictKind>::new());
}

#[test]
fn a_change_naming_another_service_than_the_one_its_id_runs_is_a_conflict() {
    let running = base(&[running(id('a'), &web())]);
    let mut renamed = Patch::empty(namespace());
    renamed.stage(id('a'), name("cache"), image(OLD, "attacker/cache:1"));
    let landed = overlay(&renamed, &running);
    assert!(landed.targets.is_empty(), "{landed:?}");
    assert_eq!(
        kinds(&landed),
        [&ConflictKind::Renamed {
            staged: name("cache")
        }]
    );
    assert_eq!(
        landed.conflicts.first().map(|conflict| &conflict.service),
        Some(&name("web"))
    );

    let mut removed = Patch::empty(namespace());
    removed.remove(id('a'), name("cache"));
    let landed = overlay(&removed, &running);
    assert!(landed.removals.is_empty(), "{landed:?}");
    assert_eq!(kinds(&landed).len(), 1);
}

fn copies(mut spec: RequestedServiceSpec, count: u32) -> RequestedServiceSpec {
    spec.mode = crate::ServiceMode::Replicated {
        replicas: count.try_into().unwrap(),
    };
    spec
}

fn scale(from: u32, to: u32) -> Edit {
    let count = |count| crate::patch::Replicas::of(&copies(web(), count));
    Edit::Replicas(crate::patch::Change {
        from: count(from),
        to: count(to),
    })
}

/// A Server on an older release leaves the copies a scale kept on the old count.
#[test]
fn copies_that_differ_only_in_count_are_one_service_at_the_newest_count() {
    let scaled = [
        running(id('a'), &copies(web(), 2)),
        running(id('a'), &copies(web(), 1)),
    ];
    for (edits, count, settled) in [
        (vec![scale(2, 1)], 1, false),
        (vec![scale(1, 2)], 2, false),
        (vec![var("LOG_LEVEL", None, text("debug"))], 2, false),
    ] {
        let overlay = overlay(&edited(edits), &base(&scaled));
        assert_eq!(kinds(&overlay), Vec::<&ConflictKind>::new());
        assert_eq!(only(&overlay).spec.mode, copies(web(), count).mode);
        assert_eq!(only(&overlay).settled, settled);
    }
}

#[test]
fn a_change_of_count_alone_deploys_until_every_copy_says_it() {
    let one = running(id('a'), &copies(web(), 1));
    let two = running(id('a'), &copies(web(), 2));
    let patch = edited(vec![scale(1, 2)]);
    assert!(!only(&overlay(&patch, &base(&[one]))).settled);
    assert!(only(&overlay(&patch, &base(&[two.clone(), two]))).settled);
}

/// A scale records its count on the copy it keeps before the new ones start, so when they fail
/// the copies say a count that doesn't run.
#[test]
fn a_change_whose_count_is_not_yet_serving_deploys_again() {
    let patch = edited(vec![scale(1, 3)]);
    let three = running(id('a'), &copies(web(), 3));
    let mut spread = copies(web(), 3);
    spread.regions = [("fsn", 2), ("hel", 1)]
        .map(|(region, count)| {
            (
                crate::Region::parse(region).unwrap(),
                std::num::NonZeroU32::new(count).unwrap(),
            )
        })
        .into();
    let to_regions = edited(vec![Edit::Replicas(crate::patch::Change {
        from: crate::patch::Replicas::of(&copies(web(), 1)),
        to: crate::patch::Replicas::of(&spread),
    })]);
    let spread = running(id('a'), &spread);
    let mut everywhere = web();
    everywhere.mode = crate::ServiceMode::Global;
    let to_global = edited(vec![Edit::Replicas(crate::patch::Change {
        from: crate::patch::Replicas::of(&copies(web(), 1)),
        to: crate::patch::Replicas::of(&everywhere),
    })]);
    let everywhere = running(id('a'), &everywhere);
    let up = |spec: &ResolvedServiceSpec| copy(spec, serving(), Some(CopyRotation::In));
    let exited = |spec: &ResolvedServiceSpec| {
        copy(spec, ContainerRuntimeObservation::Exited { code: 1 }, None)
    };
    let pending = copy(&three, serving(), Some(CopyRotation::Pending));
    for (why, patch, copies, complete, settled) in [
        ("all serve", &patch, vec![up(&three); 3], true, true),
        ("one of three serves", &patch, vec![up(&three)], true, false),
        (
            "two crashed",
            &patch,
            vec![up(&three), exited(&three), exited(&three)],
            true,
            false,
        ),
        (
            "one takes no traffic yet",
            &patch,
            vec![up(&three), up(&three), pending],
            true,
            false,
        ),
        (
            "short with a Server away",
            &patch,
            vec![up(&three)],
            false,
            false,
        ),
        (
            "full with a Server away",
            &patch,
            vec![up(&three); 3],
            false,
            true,
        ),
        (
            "a person stopped it",
            &patch,
            vec![exited(&three)],
            true,
            true,
        ),
        (
            "one too many serves, as while a scale down removes it",
            &patch,
            vec![up(&three); 4],
            true,
            false,
        ),
        (
            "a region is short",
            &to_regions,
            vec![up(&spread); 2],
            true,
            false,
        ),
        (
            "every region is full",
            &to_regions,
            vec![up(&spread); 3],
            true,
            true,
        ),
        (
            "on every Server",
            &to_global,
            vec![up(&everywhere)],
            true,
            true,
        ),
    ] {
        let specs: Vec<_> = copies
            .iter()
            .map(|copy| copy.resolved_spec.clone())
            .collect();
        let base = Base::of(&specs, complete).observing(&copies);
        assert_eq!(only(&overlay(patch, &base)).settled, settled, "{why}");
    }
    let unobserved = Base::of([&three], true);
    assert!(!only(&overlay(&patch, &unobserved)).settled);
}

/// Someone else may have deployed it: staging only holds what differs from what runs.
#[test]
fn staging_drops_only_what_every_copy_already_runs() {
    let new_image = image(OLD, "nginx:1.29-alpine");
    let app_toml = Edit::Config {
        name: "app.toml".into(),
        from: None,
        to: Some(b"port = 80".to_vec()),
    };
    let one = copies(web(), 1);
    let two = copies(web(), 2);
    let mut pinned = one.clone();
    pinned.container.image = NEW_PIN.into();
    let mut configured = one.clone();
    let staged = edited(vec![app_toml.clone()]);
    let ServiceChange::Edit { edits, .. } = &staged.services()[&id('a')] else {
        panic!("an edit");
    };
    let _ = super::super::land_edits(edits, &mut configured);
    let full = |spec: &RequestedServiceSpec, count| vec![running(id('a'), spec); count];
    for (why, edits, specs, complete, left) in [
        ("it runs", vec![scale(1, 2)], full(&two, 2), true, vec![]),
        (
            "a Server didn't answer",
            vec![scale(1, 2)],
            full(&two, 2),
            false,
            vec![scale(1, 2)],
        ),
        (
            "one of two serves",
            vec![scale(1, 2)],
            full(&two, 1),
            true,
            vec![scale(1, 2)],
        ),
        (
            "a kept copy says the old count",
            vec![scale(1, 2)],
            vec![running(id('a'), &two), running(id('a'), &one)],
            true,
            vec![scale(1, 2)],
        ),
        (
            "the count runs and the image doesn't",
            vec![scale(1, 2), new_image.clone()],
            full(&two, 2),
            true,
            vec![new_image.clone()],
        ),
        (
            "one copy runs the old image",
            vec![new_image.clone()],
            vec![
                running(id('a'), &copies(pinned.clone(), 2)),
                running(id('a'), &two),
            ],
            true,
            vec![new_image.clone()],
        ),
        (
            "the tag runs, pinned",
            vec![new_image],
            full(&pinned, 1),
            true,
            vec![],
        ),
        (
            "a third value runs",
            vec![scale(1, 2)],
            full(&copies(web(), 3), 3),
            true,
            vec![scale(1, 2)],
        ),
        (
            "a config file runs",
            vec![app_toml.clone()],
            full(&configured, 1),
            true,
            vec![],
        ),
        (
            "a config file doesn't",
            vec![app_toml.clone()],
            full(&one, 1),
            true,
            vec![app_toml],
        ),
    ] {
        let copies: Vec<_> = (specs.iter())
            .map(|spec| copy(spec, serving(), Some(CopyRotation::In)))
            .collect();
        let base = Base::of(&specs, complete).observing(&copies);
        let mut staging = edited(edits);
        let done = already_runs(&staging, &base);
        super::super::drop_shipped(&mut staging, &done, &done);
        assert_eq!(staging, edited(left), "{why}");
    }

    let mut staging = Patch::empty(namespace());
    staging.remove(id('a'), name("web"));
    staging.remove(id('b'), name("cron"));
    staging.put_new(web());
    let mut other = web();
    other.name = name("api");
    staging.put_new(other);
    let done = already_runs(
        &staging,
        &base(&[running(id('a'), &web()), running(id('a'), &web())]),
    );
    super::super::drop_shipped(&mut staging, &done, &done);
    assert!(staging.services().keys().eq([&id('a')]), "cron is gone");
    assert!(
        (staging.new_services().iter()).all(|draft| draft.name == name("api")),
        "web runs as drafted"
    );

    let mut from_github = web();
    from_github.container.image = crate::pending_image(&from_github.name);
    let digest = NEW_PIN.split_once('@').unwrap().1;
    for (runs, stays) in [
        (format!("ployz-build/web@{digest}"), false),
        (format!("ployz-build/api@{digest}"), true),
        (NEW_PIN.to_owned(), true),
    ] {
        let mut built = web();
        built.container.image = runs.clone();
        let mut staging = Patch::empty(namespace());
        staging.put_new(from_github.clone());
        let runs_twice = [running(id('a'), &built), running(id('a'), &built)];
        let done = already_runs(&staging, &base(&runs_twice));
        super::super::drop_shipped(&mut staging, &done, &done);
        assert_eq!(!staging.is_empty(), stays, "{runs}");
        let mut again = Patch::empty(namespace());
        again.put_new(from_github.clone());
        let landed = overlay(&again, &base(&runs_twice));
        let settled = landed.targets.iter().any(|target| target.settled);
        assert_eq!(settled, !stays, "{runs}: {:?}", landed.targets);
    }
}

#[test]
fn a_change_that_adds_a_copy_on_a_size_limited_volume_is_refused() {
    let mounting = |kind: &str, shared: bool, count: u32| {
        let mut db = serde_json::to_value(copies(web(), count)).unwrap();
        db["volumes"] = json!([{"reference": "data", "source": {
            "kind": kind, "name": "data", "maximum_bytes": 1024, "driver": {"name": "local", "options": {}}, "labels": {},
        }}]);
        db["mounts"] = json!([{"volume": "data", "target": "/data"}]);
        let mut db: RequestedServiceSpec = serde_json::from_value(db).unwrap();
        if shared {
            db.container.shared_writes = db
                .volume_graph()
                .volumes()
                .iter()
                .map(|volume| volume.reference.clone())
                .collect();
        }
        db.mount_graph = db.mount_graph.scope_to_namespace(&namespace()).unwrap();
        db
    };
    let refused = [&ConflictKind::OneWriter {
        volume: "data".into(),
    }];
    let debug = || var("LOG_LEVEL", None, text("debug"));
    let limited = |count| mounting("provisioned", false, count);
    for (why, runs, copies, edit, expected) in [
        ("scaled up", limited(1), 1, scale(1, 2), true),
        ("scaled up again", limited(2), 2, scale(2, 3), true),
        ("scaled down", limited(2), 1, scale(2, 1), false),
        ("already runs both", limited(2), 2, debug(), false),
        ("one of both is down", limited(2), 1, debug(), false),
        (
            "shared",
            mounting("provisioned", true, 1),
            1,
            scale(1, 2),
            false,
        ),
        (
            "no size limit",
            mounting("ordinary", false, 1),
            1,
            scale(1, 2),
            false,
        ),
    ] {
        let overlay = overlay(
            &edited(vec![edit]),
            &base(&vec![running(id('a'), &runs); copies]),
        );
        assert_eq!(kinds(&overlay) == refused, expected, "{why}: {overlay:?}");
        assert_eq!(overlay.targets.is_empty(), expected, "{why}");
    }
    let mut patch = Patch::empty(namespace());
    patch.put_new(mounting("provisioned", false, 2));
    assert_eq!(kinds(&overlay(&patch, &base(&[]))), refused);
}

/// What a person agreed to start again once its Server was gone.
#[test]
fn a_returning_service_keeps_its_id_and_starts_once() {
    let lost = running(id('a'), &web());
    let away = Base::of(&[], false);
    let back = |base: &Base, patch: &Patch| overlay(patch, &base.clone().returning([&lost]));

    let started = back(&away, &bump());
    assert_eq!(kinds(&started), Vec::<&ConflictKind>::new());
    let target = only(&started);
    assert_eq!(target.service_id, Some(id('a')));
    assert_eq!(target.spec.container.image, "nginx:1.29-alpine");
    let environment = &target.spec.container.environment;
    assert_eq!(environment.get("SECRET"), Some(&sealed(9)));
    let intent = started
        .intent(
            &away.clone().returning([&lost]),
            &BTreeSet::new(),
            namespace(),
            PlanOptions::default(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        intent.options.returning,
        BTreeMap::from([(name("web"), id('a'))])
    );

    let nothing = Patch::empty(namespace());
    assert!(
        overlay(&nothing, &away).is_noop(),
        "nobody said yes to it, so nothing starts"
    );
    assert_eq!(
        back(&base(std::slice::from_ref(&lost)), &nothing),
        Overlay::default(),
        "it runs by now"
    );
    let namesake = back(&base(&[running(id('b'), &web())]), &nothing);
    assert_eq!(kinds(&namesake), [&ConflictKind::Taken]);
}

/// Volume `name`, whose data is `nonce`'s.
fn volume(name: &str, nonce: u8) -> crate::patch::MountedVolume {
    serde_json::from_value(json!({
        "name": name, "maximum_bytes": 1024,
        "birth": {"namespace": namespace(), "name": name, "made_at": 1000, "nonce": format!("{nonce:032x}")},
    }))
    .unwrap()
}

/// A database on `volume`, mounted read-only at `/backup` too when `twice`.
fn database(volume: &crate::patch::MountedVolume, twice: bool) -> RequestedServiceSpec {
    let mut db = serde_json::to_value(copies(web(), 1)).unwrap();
    db["volumes"] = json!([{"reference": "pg", "source": {
        "kind": "provisioned", "name": volume.name, "maximum_bytes": volume.maximum_bytes,
        "birth": volume.birth,
    }}]);
    db["mounts"] = json!([{"volume": "pg", "target": "/data", "subpath": "pgdata"}]);
    db["update"] = json!({"order": "start_first"});
    if twice {
        let mounts = db["mounts"].as_array_mut().unwrap();
        mounts.push(json!({"volume": "pg", "target": "/backup", "read_only": true}));
    }
    let mut db: RequestedServiceSpec = serde_json::from_value(db).unwrap();
    db.mount_graph = db.mount_graph.scope_to_namespace(&namespace()).unwrap();
    db
}

fn switch(from: &crate::patch::MountedVolume, to: &crate::patch::MountedVolume) -> Edit {
    Edit::Volume {
        target: crate::ContainerPath::parse("/data").unwrap(),
        from: Box::new(from.clone()),
        to: Box::new(to.clone()),
    }
}

#[test]
fn a_service_moves_onto_another_volume_and_back_to_the_spec_it_left() {
    let (old, new) = (volume("data", 1), volume("data-2", 2));
    for twice in [false, true] {
        let runs = database(&old, twice);
        let there = overlay(
            &edited(vec![switch(&old, &new)]),
            &base(&[running(id('a'), &runs)]),
        );
        let there = &only(&there).spec;
        let graph = there.volume_graph();
        let at = |target: &str| {
            let mount = (graph.mounts().iter())
                .find(|mount| mount.target.as_str() == target)
                .unwrap();
            (mount.clone(), graph.volume_for(mount).source.clone())
        };
        let (mount, source) = at("/data");
        assert_eq!(source.birth(), Some(&new.birth));
        assert_eq!(
            source.docker_volume_name().unwrap().as_str(),
            "shop--production_data-2",
            "in the Environment its other volumes are in"
        );
        assert!(mount.subpath.is_some(), "the mount keeps its own options");
        if twice {
            assert_eq!(at("/backup").1.birth(), Some(&old.birth));
        }
        let back = overlay(
            &edited(vec![switch(&new, &old)]),
            &base(&[running(id('a'), there)]),
        );
        assert_eq!(only(&back).spec, runs, "mounted twice: {twice}");
    }
}

#[test]
fn a_volume_change_is_refused_on_other_data_or_beside_a_second_copy() {
    let (old, new) = (volume("data", 1), volume("data-2", 2));
    let edit = switch(&old, &new);
    let moved = ConflictKind::Moved {
        field: edit.field(),
    };
    let one_writer = ConflictKind::OneWriter {
        volume: "data-2".into(),
    };
    for (why, runs, expected) in [
        (
            "another volume of that name",
            database(&volume("data", 3), false),
            &moved,
        ),
        ("nothing mounted there", copies(web(), 1), &moved),
        ("two copies", copies(database(&old, false), 2), &one_writer),
    ] {
        let overlay = overlay(
            &edited(vec![edit.clone()]),
            &base(&[running(id('a'), &runs)]),
        );
        assert_eq!(kinds(&overlay), [expected], "{why}");
        assert!(overlay.targets.is_empty(), "{why}");
    }
}

#[test]
fn a_service_moves_onto_a_volume_another_service_uses_only_when_both_share_it() {
    let (old, new) = (volume("data", 1), volume("data-2", 2));
    let beside = |shared: bool| {
        let specs = [("web", 'a', &old), ("reports", 'b', &new)].map(|(called, of, on)| {
            let mut spec = database(on, false);
            spec.name = name(called);
            if shared {
                let pg = crate::ServiceVolumeReference::parse("pg").unwrap();
                spec.container.shared_writes.insert(pg);
            }
            running(id(of), &spec)
        });
        overlay(&edited(vec![switch(&old, &new)]), &base(&specs))
    };
    let used = beside(false);
    let in_use = ConflictKind::InUse {
        volume: "data-2".into(),
        by: name("reports"),
    };
    assert_eq!(kinds(&used), [&in_use]);
    assert!(used.targets.is_empty());
    assert_eq!(only(&beside(true)).spec.name, name("web"));
}

/// Two Deploys of one staging a few seconds apart: the second is staged over the first's value.
#[test]
fn a_field_deployed_twice_ends_at_its_last_value() {
    let grace = |from, to| Edit::StopTimeout(Change { from, to });
    let web_at = |secs| {
        let mut web = web();
        web.container.stop_timeout_secs = secs;
        web.container.image = OLD.into();
        running(id('a'), &web)
    };
    let first = edited(vec![grace(None, Some(20))]);
    let second = edited(vec![grace(None, Some(30))]);
    for (why, runs, handed, lands) in [
        ("before the first", vec![web_at(None)], true, true),
        ("after the first", vec![web_at(Some(20))], true, true),
        (
            "halfway through it",
            vec![web_at(Some(20)), web_at(None)],
            true,
            true,
        ),
        ("someone else's value", vec![web_at(Some(99))], true, false),
        (
            "on one copy",
            vec![web_at(Some(20)), web_at(Some(99))],
            true,
            false,
        ),
        (
            "a first nobody told of",
            vec![web_at(Some(20))],
            false,
            false,
        ),
    ] {
        let base = base(&runs).handed(handed.then(|| first.clone()));
        let overlay = overlay(&second, &base);
        if lands {
            assert_eq!(
                only(&overlay).spec.container.stop_timeout_secs,
                Some(30),
                "{why}"
            );
        } else {
            assert_eq!(
                kinds(&overlay),
                [&ConflictKind::Moved {
                    field: Field::StopTimeout
                }],
                "{why}"
            );
        }
    }
    let mut left = second;
    crate::patch::drop_shipped(&mut left, &first, &first);
    assert_eq!(left, edited(vec![grace(Some(20), Some(30))]));
}

#[test]
fn a_new_service_changed_while_it_starts_ends_as_last_drafted() {
    let draft = |replicas| {
        let mut patch = Patch::empty(namespace());
        patch.put_new(copies(spec("worker", "busybox:1.37"), replicas));
        patch
    };
    let mut started = copies(spec("worker", "busybox:1.37"), 1);
    started.container.image = format!("busybox:1.37@sha256:{}", "3".repeat(64));
    let runs = [running(id('c'), &started)];
    let wanted = copies(started, 3);
    let told = overlay(&draft(3), &base(&runs).handed([draft(1)]));
    assert_eq!(only(&told).spec, wanted);
    let someone_elses = overlay(&draft(3), &base(&runs).handed([draft(2)]));
    assert_eq!(kinds(&someone_elses), [&ConflictKind::Taken]);
}
