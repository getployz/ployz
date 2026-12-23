use serde_json::json;

use super::*;
use crate::patch::Edit;
use crate::patch::tests::{OLD, id, image, name, namespace, sealed, spec, text, var};
use crate::{EnvValue, PruneScope, ResolvedServiceSpec, ResolvedUpdateConfig, ServiceId};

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

fn base(specs: &[ResolvedServiceSpec]) -> Base {
    Base::of(specs, true)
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
        let installed = base(&[running(id('a'), &db)]);
        let overlay = overlay(&bump(), &installed);
        let sent = serde_json::to_value(only(&overlay)).unwrap();
        let sent: RequestedServiceSpec = serde_json::from_value(sent["spec"].clone()).unwrap();
        let read = patch_to(namespace(), std::slice::from_ref(&sent), &installed);
        assert_eq!(read, Ok(bump()), "an approver reads the edit alone");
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
            .intent(&base(&[]), namespace(), PlanOptions::default())
            .is_err()
    );
}

#[test]
fn landing_on_its_own_result_settles_every_target() {
    let first = overlay(&bump(), &base(&[running(id('a'), &web())]));
    let mut deployed = only(&first).spec.clone();
    deployed.container.image = NEW_PIN.into();
    let again = overlay(&bump(), &base(&[running(id('a'), &deployed)]));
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
    let again = overlay(&patch, &base(&[running(id('d'), &started)]));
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
/// snapshot's or a dependency's Service from the target, and changes none of it.
#[test]
fn a_patch_deploys_only_what_it_names() {
    let mut patch = bump();
    patch.remove(id('b'), name("cron"));
    let specs = [
        running(id('a'), &web()),
        running(id('b'), &spec("cron", OLD)),
        running(id('c'), &spec("db", OLD)),
    ];
    let base = base(&specs);
    let intent = overlay(&patch, &base)
        .intent(&base, namespace(), PlanOptions::default())
        .unwrap()
        .unwrap();
    let selected: Vec<_> = (intent.options.selected.iter())
        .map(|attempt| attempt.name.clone())
        .collect();
    assert_eq!(selected, [name("cron"), name("web")]);
    assert!(intent.options.removals.contains(&name("cron")));
    assert_eq!(intent.options.prune, PruneScope::Removals);
    let target: Vec<_> = intent.target.iter().map(|spec| spec.name.clone()).collect();
    assert_eq!(target, [name("web"), name("db")]);
}

#[test]
fn an_empty_overlay_never_becomes_a_deploy() {
    let empty = overlay(
        &Patch::empty(namespace()),
        &base(&[running(id('a'), &web())]),
    );
    assert_eq!(
        empty.intent(&base(&[]), namespace(), PlanOptions::default()),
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

/// An approver reads the Patch this makes, so it names each field the signed specs change on
/// any copy, and refuses a change no line would name.
#[test]
fn the_patch_to_the_signed_specs_names_every_change_on_every_copy_or_refuses() {
    let old = running(id('a'), &web());
    let mut half = web();
    half.container.image = NEW_PIN.into();
    let half = running(id('a'), &half);
    let mut signed = half.to_requested();
    let installed = base(&[half, old]);
    signed
        .container
        .environment
        .insert("NODE_OPTIONS".into(), EnvValue::Text("--import=x".into()));
    let worker = spec("worker", NEW_PIN);
    let patch = patch_to(namespace(), &[signed.clone(), worker.clone()], &installed).unwrap();
    let mut said = edited(vec![
        image(OLD, NEW_PIN),
        var("NODE_OPTIONS", None, text("--import=x")),
    ]);
    said.put_new(worker);
    assert_eq!(patch, said);

    signed.container.privileged = true;
    assert_eq!(
        patch_to(namespace(), &[signed], &installed),
        Err(Unshown::Uncarried(name("web")))
    );
}

#[test]
fn a_field_two_copies_hold_apart_has_no_one_value_to_change_from() {
    let mut other = web();
    other.container.image = NEW_PIN.into();
    let installed = base(&[running(id('a'), &web()), running(id('a'), &other)]);
    let mut signed = web();
    signed.container.image = NEW_PIN
        .replace("sha256:", "sha256:0")
        .chars()
        .take(NEW_PIN.len())
        .collect();
    assert_eq!(
        patch_to(namespace(), &[signed], &installed),
        Err(Unshown::Apart {
            service: name("web"),
            field: Field::Image
        })
    );
}
