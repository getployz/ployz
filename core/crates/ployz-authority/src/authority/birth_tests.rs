#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::authority::{
    ApprovedChange, AutoDeployRule, RuleBasis, RuleTerms,
    rule::template,
    rule_draft::tests::{terms_json, view_json},
};

const IMAGE: &str = "nginx@sha256:0000000000000000000000000000000000000000000000000000000000000001";
/// 3 Nov 2026 14:02 UTC.
const MADE: u64 = 1_793_714_520_000;
const DAY: u64 = 86_400_000;

static APP: std::sync::LazyLock<Namespace> =
    std::sync::LazyLock::new(|| Namespace::parse("app").unwrap());
static NONE_PLANNED: PlannedVolumes = BTreeMap::new();
static NONE_MINTED: Births = BTreeMap::new();

impl Mounts<'static> {
    /// A spec's mounts in Namespace `app`, with no names from the Store and no birth
    /// minted.
    pub(crate) fn unnamed(now: Timestamp) -> Self {
        Mounts {
            namespace: &APP,
            volumes: &NONE_PLANNED,
            minted: &NONE_MINTED,
            now,
            against: None,
        }
    }
}

fn namespace() -> Namespace {
    APP.clone()
}

fn declared() -> DockerVolumeName {
    DockerVolumeName::parse("vol-1").unwrap()
}

fn files(birth: Option<&VolumeBirth>) -> RequestedServiceSpec {
    let mut source = json!({"kind": "provisioned", "name": "vol-1", "maximum_bytes": 1024});
    if let Some(birth) = birth {
        source["birth"] = serde_json::to_value(birth).unwrap();
    }
    mounting(source, json!({"volume": "data", "target": "/srv/previews"}))
}

fn mounting(source: Value, mount: Value) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": "files",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": IMAGE, "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": source}],
        "mounts": [mount]
    }))
    .unwrap()
}

fn planned(name: &str, unborn: bool) -> PlannedVolumes {
    BTreeMap::from([(
        declared(),
        PlannedVolume {
            name: name.to_owned(),
            unborn,
            moved: false,
        },
    )])
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn previews() -> VolumeBirth {
    VolumeBirth {
        namespace: namespace(),
        name: "previews".to_owned(),
        made_at: at(MADE),
        nonce: BirthNonce::from_bytes([9; 16]),
        adopts: None,
        first_on: None,
        restored: false,
    }
}

fn lines(spec: &RequestedServiceSpec, volumes: &PlannedVolumes, minted: &Births) -> Vec<String> {
    let mounts = Mounts {
        namespace: &APP,
        volumes,
        minted,
        now: at(MADE + 16 * DAY),
        against: None,
    };
    ApprovedChange::of(
        std::slice::from_ref(spec),
        &namespace(),
        (&BTreeMap::new(), &BTreeMap::new()),
        &mounts,
    )
    .unwrap()
    .iter()
    .flat_map(ApprovedChange::lines)
    .collect()
}

#[test]
fn the_approval_that_first_mounts_a_volume_mints_it_and_says_it_is_new() {
    let volumes = planned("previews", true);
    let mut target = vec![files(None)];
    let minted = mint(
        &mut target,
        (&namespace(), &volumes, None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    let birth = minted
        .get(&declared())
        .expect("a birth for the unborn Volume");
    assert_eq!(
        (&birth.namespace, birth.name.as_str()),
        (&namespace(), "previews")
    );
    let [spec] = target.as_slice() else {
        panic!("one spec");
    };
    assert_eq!(spec.volume_graph().volumes()[0].source.birth(), Some(birth));
    assert_eq!(carried(spec, &minted), minted);
    assert_eq!(
        birth.first_on,
        Some(MachineId::parse("1".repeat(32)).unwrap())
    );
    let lines = lines(spec, &volumes, &minted);
    assert!(
        lines.contains(
            &"  mounts managed volume previews at /srv/previews, read-write: a new volume"
                .to_owned()
        ),
        "{lines:#?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("\"volumes\"") || line.starts_with("  volumes ")),
        "the mount shows as its line, not as JSON: {lines:#?}"
    );
}

#[test]
fn shared_writes_need_no_exclusive_first_server() {
    let mut shared = files(None);
    shared
        .container
        .shared_writes
        .insert(shared.volume_graph().mounts()[0].volume.clone());
    let minted = mint(
        [&mut shared],
        (&namespace(), &planned("previews", true), None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| None,
    )
    .unwrap();
    assert_eq!(minted[&declared()].first_on, None);
}

/// Cloud lists a Volume as new but relays a spec that already carries an old birth: the
/// signer keeps that birth and says whose data it is, so declining starts nothing new.
#[test]
fn a_birth_cloud_relays_as_new_reads_as_the_data_it_names() {
    let volumes = planned("thumbs", true);
    let saved = VolumeBirth {
        first_on: Some(MachineId::parse("2".repeat(32)).unwrap()),
        ..previews()
    };
    let mut target = vec![files(Some(&saved))];
    let minted = mint(
        &mut target,
        (&namespace(), &volumes, None),
        at(MADE + 16 * DAY),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    assert!(minted.is_empty(), "nothing minted over a relayed birth");
    assert_eq!(
        target[0].volume_graph().volumes()[0].source.birth(),
        Some(&saved)
    );
    let mut retargeted = saved.clone();
    retargeted.first_on = Some(MachineId::parse("1".repeat(32)).unwrap());
    let mut unrestored = VolumeBirth {
        restored: true,
        ..saved
    };
    let restored = [files(Some(&unrestored))];
    unrestored.restored = false;
    for (changed, base) in [(&retargeted, &target[0]), (&unrestored, &restored[0])] {
        assert!(matches!(
            reviewed(&files(Some(changed)), approved(base), &[], &[], &minted),
            Err(BirthError::Retargeted(_))
        ));
    }
    let lines = lines(&target[0], &volumes, &minted);
    assert!(
        lines.contains(
            &"  mounts managed volume previews at /srv/previews, read-write: data made as \
              previews, 3 Nov 14:02 UTC, 16 days ago (Ployz Cloud calls it thumbs)"
                .to_owned()
        ),
        "{lines:#?}"
    );
}

#[test]
fn a_volume_from_before_births_reads_as_legacy() {
    let volumes = planned("previews", false);
    let mut target = vec![files(None)];
    let minted = mint(
        &mut target,
        (&namespace(), &volumes, None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    assert!(minted.is_empty());
    let lines = lines(&target[0], &volumes, &minted);
    assert!(
        lines.contains(
            &"  mounts managed volume app_vol-1 at /srv/previews, read-write: data from before \
              this version of Ployz recorded where data began (Ployz Cloud calls it previews)"
                .to_owned()
        ),
        "{lines:#?}"
    );
}

#[test]
fn a_birth_from_another_environment_is_refused_before_signing() {
    let other = VolumeBirth {
        namespace: Namespace::parse("app-preview").unwrap(),
        ..previews()
    };
    let mut target = vec![files(Some(&other))];
    let refused = mint(
        &mut target,
        (&namespace(), &planned("previews", false), None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    );
    assert!(matches!(refused, Err(BirthError::OtherEnvironment(_))));
}

/// Two Volumes from before births that Ployz Cloud names alike read apart: each line
/// names the Volume as its Servers check it, and Cloud's name only beside it.
#[test]
fn two_legacy_volumes_cloud_names_alike_read_apart() {
    let named = |declared: &str| {
        let spec = mounting(
            json!({"kind": "provisioned", "name": declared, "maximum_bytes": 1024}),
            json!({"volume": "data", "target": "/srv/previews"}),
        );
        let volumes = BTreeMap::from([(
            DockerVolumeName::parse(declared).unwrap(),
            PlannedVolume {
                name: "previews".to_owned(),
                unborn: false,
                moved: false,
            },
        )]);
        lines(&spec, &volumes, &Births::new())
    };
    let (one, two) = (named("vol-1"), named("vol-2"));
    assert_ne!(one, two);
    assert!(
        two.contains(
            &"  mounts managed volume app_vol-2 at /srv/previews, read-write: data from before \
              this version of Ployz recorded where data began (Ployz Cloud calls it previews)"
                .to_owned()
        ),
        "{two:#?}"
    );
}

/// A Docker volume and a managed one with the same data read apart, since the kind of
/// storage is signed.
#[test]
fn a_docker_volume_and_a_managed_one_read_apart() {
    let birth = serde_json::to_value(previews()).unwrap();
    let mount = json!({"volume": "data", "target": "/srv/previews"});
    let managed = mounting(
        json!({"kind": "provisioned", "name": "vol-1", "maximum_bytes": 1024, "birth": birth}),
        mount.clone(),
    );
    let docker = mounting(
        json!({"kind": "ordinary", "name": "vol-1", "driver": {"name": "local"}, "birth": birth}),
        mount,
    );
    let volumes = planned("previews", false);
    let docker = lines(&docker, &volumes, &Births::new());
    assert_ne!(lines(&managed, &volumes, &Births::new()), docker);
    assert!(
        docker.contains(
            &"  mounts Docker volume previews at /srv/previews, read-write: data made as \
              previews, 3 Nov 14:02 UTC, 16 days ago"
                .to_owned()
        ),
        "{docker:#?}"
    );
}

/// A mount with a subpath, no initial copy and labels keeps its line, which shows each
/// of them, rather than falling back to the spec's JSON.
#[test]
fn a_mount_with_more_settings_keeps_its_line_and_shows_them() {
    let volumes = planned("previews", true);
    let mut target = vec![mounting(
        json!({"kind": "provisioned", "name": "vol-1", "maximum_bytes": 1024, "labels": {"team": "a"}}),
        json!({"volume": "data", "target": "/srv/previews", "subpath": "logs", "no_copy": true}),
    )];
    let minted = mint(
        &mut target,
        (&namespace(), &volumes, None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    let lines = lines(&target[0], &volumes, &minted);
    assert!(
        lines.contains(
            &"  mounts managed volume previews at /srv/previews, subpath logs, no initial copy, \
              labels {\"team\":\"a\"}, read-write: a new volume"
                .to_owned()
        ),
        "{lines:#?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("  volumes ") || line.starts_with("  mounts [")),
        "the mount shows as its line, not as JSON: {lines:#?}"
    );
}

/// A rule approved for some Services mints births only for the Volumes those Services
/// mount, so the Store records none for a Volume another Service alone mounts.
#[test]
fn a_rule_mints_only_for_the_services_it_covers() {
    let mut view: Value = view_json();
    let provisioned = |name: &str| json!([{"reference": "data", "source": {"kind": "provisioned", "name": name, "maximum_bytes": 1024}}]);
    let mount = json!([{"volume": "data", "target": "/srv/data"}]);
    view["target"][0]["volumes"] = provisioned("vol-1");
    view["target"][0]["mounts"] = mount.clone();
    view["target"][1]["volumes"] = provisioned("vol-2");
    view["target"][1]["mounts"] = mount;
    view["volumes"] = json!({
        "vol-1": {"name": "web-data", "unborn": true},
        "vol-2": {"name": "cache-data", "unborn": true},
    });
    let mut basis: RuleBasis = serde_json::from_value(view).unwrap();
    let terms: RuleTerms = serde_json::from_value(terms_json()).unwrap();
    let names = basis.branch_services();
    assert_eq!(names, [ServiceName::parse("web").unwrap()]);
    AutoDeployRule::draft(&mut basis, &names, terms).unwrap();
    assert_eq!(
        basis.minted.keys().collect::<Vec<_>>(),
        [&declared()],
        "only web's Volume is minted"
    );
    assert_eq!(
        basis.target[1].volume_graph().volumes()[0].source.birth(),
        None
    );
}

/// A rule that adds a mount mints its birth, prints the mount's line in full, and
/// approves the spec a push sends once the Store records that birth.
#[test]
fn a_rule_that_adds_a_mount_mints_it_and_prints_the_line() {
    let mut view: Value = view_json();
    view["target"][0]["volumes"] = json!([{"reference": "data", "source": {"kind": "provisioned", "name": "vol-1", "maximum_bytes": 1024}}]);
    view["target"][0]["mounts"] = json!([{"volume": "data", "target": "/srv/previews"}]);
    view["volumes"] = json!({"vol-1": {"name": "previews", "unborn": true}});
    let mut basis: RuleBasis = serde_json::from_value(view).unwrap();
    let terms: RuleTerms = serde_json::from_value(terms_json()).unwrap();
    let names = basis.branch_services();
    let rule = AutoDeployRule::draft(&mut basis, &names, terms).unwrap();
    let birth = basis
        .minted
        .get(&declared())
        .expect("the rule minted a birth");
    assert_eq!(
        birth.first_on,
        Some(MachineId::parse("1".repeat(32)).unwrap())
    );
    let draft = rule.drafted(&basis).unwrap();
    assert_eq!(draft.births, basis.minted);
    let web = &draft.summary.services[0];
    assert!(
        web.settings.contains(
            &"mounts managed volume previews at /srv/previews, read-write: a new volume".to_owned()
        ),
        "{:#?}",
        web.settings
    );
    assert!(
        !web.settings.iter().any(|line| line.starts_with("volumes ")),
        "{:#?}",
        web.settings
    );
    let pushed = basis.target[0].clone();
    assert_eq!(
        pushed.volume_graph().volumes()[0].source.birth(),
        Some(birth)
    );
    assert_eq!(
        template(&pushed, &basis.namespace).unwrap(),
        rule.services[0].template
    );
}

#[test]
fn a_rule_asks_about_each_mount_of_existing_data() {
    let mut view: Value = view_json();
    view["target"][0]["volumes"] = json!([
        {"reference": "new", "source": {"kind": "provisioned", "name": "vol-1", "maximum_bytes": 1024}},
        {"reference": "old", "source": {"kind": "provisioned", "name": "vol-2", "maximum_bytes": 1024}},
    ]);
    view["target"][0]["mounts"] = json!([
        {"volume": "new", "target": "/srv/new"},
        {"volume": "old", "target": "/srv/old"},
    ]);
    view["volumes"] = json!({
        "vol-1": {"name": "previews", "unborn": true},
        "vol-2": {"name": "uploads", "unborn": false},
    });
    let mut basis: RuleBasis = serde_json::from_value(view).unwrap();
    let terms: RuleTerms = serde_json::from_value(terms_json()).unwrap();
    let names = basis.branch_services();
    let rule = AutoDeployRule::draft(&mut basis, &names, terms).unwrap();
    let web = &rule.drafted(&basis).unwrap().summary.services[0];
    let [asked] = web.confirm.as_slice() else {
        panic!("{:#?}", web.confirm);
    };
    assert!(
        asked.contains(" at /srv/old, ") && asked.contains(super::LEGACY),
        "{asked}"
    );
    assert!(web.settings.contains(asked), "{:#?}", web.settings);
}

/// Data outside Ployz, an external Docker volume or a host path, also asks for a yes
/// before a rule signs. A tmpfs holds no data and asks nothing.
#[test]
fn a_rule_asks_about_each_mount_of_data_outside_ployz() {
    let mut view: Value = view_json();
    view["target"][0]["volumes"] = json!([
        {"reference": "archive", "source": {"kind": "external", "name": "customer-db"}},
        {"reference": "host", "source": {"kind": "bind", "machine_path": "/var/exports"}},
        {"reference": "scratch", "source": {"kind": "tmpfs"}},
    ]);
    view["target"][0]["mounts"] = json!([
        {"volume": "archive", "target": "/archive"},
        {"volume": "host", "target": "/exports", "read_only": true},
        {"volume": "scratch", "target": "/tmp/scratch"},
    ]);
    let mut basis: RuleBasis = serde_json::from_value(view).unwrap();
    let terms: RuleTerms = serde_json::from_value(terms_json()).unwrap();
    let names = basis.branch_services();
    let rule = AutoDeployRule::draft(&mut basis, &names, terms).unwrap();
    let web = &rule.drafted(&basis).unwrap().summary.services[0];
    let [external, bind] = web.confirm.as_slice() else {
        panic!("{:#?}", web.confirm);
    };
    assert!(
        external.contains("customer-db") && external.contains(" at /archive, read-write"),
        "{external}"
    );
    assert!(
        bind.contains("/var/exports") && bind.contains(" at /exports, read-only"),
        "{bind}"
    );
}

fn thumbs(nonce: u8) -> VolumeBirth {
    VolumeBirth {
        nonce: BirthNonce::from_bytes([nonce; 16]),
        ..previews()
    }
}

/// What a Machine is handed for `spec`: scoped and resolved.
fn resolved(spec: &RequestedServiceSpec) -> crate::ResolvedServiceSpec {
    let mut spec = spec.clone();
    spec.mount_graph = spec.mount_graph.scope_to_namespace(&namespace()).unwrap();
    let id = crate::ServiceId::parse("c".repeat(32)).unwrap();
    spec.to_resolved(id, crate::ResolvedUpdateConfig::default())
        .unwrap()
}

/// `spec` as a Server lists its Container, labelled with the origins its mounts expect
/// unless `legacy`, as a Container from before origins.
fn listed(spec: &RequestedServiceSpec, running: bool, legacy: bool) -> ContainerObservation {
    let resolved_spec = resolved(spec);
    let mut labels = BTreeMap::new();
    if let (false, Some(origins)) = (
        legacy,
        MountOrigins::of(resolved_spec.volume_graph()).unwrap(),
    ) {
        labels.insert(
            crate::labels::VOLUME_ORIGINS.to_owned(),
            origins.label().unwrap(),
        );
    }
    ContainerObservation::try_from(crate::ContainerObservationParts {
        container_id: crate::ContainerId::parse("a".repeat(64)).unwrap(),
        display_name: spec.name.to_string(),
        created_at_unix_nanos: 0,
        machine_id: crate::MachineId::parse("6".repeat(32)).unwrap(),
        namespace: namespace(),
        kind: ContainerKind::ServiceContainer,
        runtime: match running {
            true => ContainerRuntimeObservation::Running {
                health: crate::HealthObservation::Unhealthy,
            },
            false => ContainerRuntimeObservation::Exited { code: 0 },
        },
        effective_healthcheck: None,
        resolved_spec,
        address: None,
        labels,
        rotation: None,
        r#gen: None,
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

fn named(mut spec: RequestedServiceSpec, name: &str) -> RequestedServiceSpec {
    spec.name = ServiceName::parse(name).unwrap();
    spec
}

fn approved(spec: &RequestedServiceSpec) -> Before {
    Before::Approved(Approved {
        spec: spec.clone(),
        signed_at: at(MADE + DAY),
    })
}

/// `spec`'s mounts against `before`, with `containers` listed and `unanswered` silent.
fn reviewed(
    spec: &RequestedServiceSpec,
    before: Before,
    containers: &[ContainerObservation],
    unanswered: &[&str],
    minted: &Births,
) -> Result<(Vec<String>, Vec<String>), BirthError> {
    reviewed_unheard(
        spec,
        before,
        containers,
        (unanswered.iter())
            .map(|name| ((*name).to_owned(), crate::Unheard::NoAnswer))
            .collect(),
        minted,
    )
}

fn reviewed_unheard(
    spec: &RequestedServiceSpec,
    before: Before,
    containers: &[ContainerObservation],
    unheard: Vec<(String, crate::Unheard)>,
    minted: &Births,
) -> Result<(Vec<String>, Vec<String>), BirthError> {
    let held = Held::of(&APP, containers, unheard);
    let before = BTreeMap::from([(spec.name.clone(), before)]);
    let mounts = Mounts {
        namespace: &APP,
        volumes: &planned("previews", false),
        minted,
        now: at(MADE + 16 * DAY),
        against: Some(Against {
            before: &before,
            held: Some(&held),
        }),
    };
    let lines = mounts.lines(spec)?;
    let text = |lines: Vec<Shown>| lines.into_iter().map(String::from).collect();
    Ok((text(lines.lines), text(lines.confirm)))
}

#[test]
fn an_image_bump_onto_the_data_the_servers_run_collapses_and_asks_nothing() {
    let base = files(Some(&previews()));
    let mut bumped = base.clone();
    bumped.container.image = IMAGE.replace("0001", "0002");
    let (lines, confirm) = reviewed(
        &bumped,
        approved(&base),
        &[listed(&base, true, false)],
        &[],
        &Births::new(),
    )
    .unwrap();
    assert_eq!(
        lines,
        ["1 volume keeps the data you approved (signed 4 Nov 14:02 UTC)"]
    );
    assert!(confirm.is_empty(), "{confirm:#?}");
}

/// Cloud offers a genuine older version as the base. It matches the proposed data, but
/// the Server runs other data, so the line asks rather than collapsing.
#[test]
fn a_stale_base_asks_when_the_servers_run_other_data() {
    let base = files(Some(&previews()));
    let (_, confirm) = reviewed(
        &base,
        approved(&base),
        &[listed(&files(Some(&thumbs(3))), true, false)],
        &[],
        &Births::new(),
    )
    .unwrap();
    assert_eq!(confirm.len(), 1, "{confirm:#?}");
    assert!(
        confirm[0].contains(", not what a container of files mounts"),
        "{confirm:#?}"
    );
}

/// A birth swapped in at the same target asks, and two births with the same name and time
/// read apart by their origins.
#[test]
fn a_swapped_birth_asks_and_reads_apart_from_its_look_alike() {
    let base = files(Some(&previews()));
    let swapped = files(Some(&thumbs(8)));
    let (_, confirm) = reviewed(
        &swapped,
        approved(&base),
        &[listed(&base, true, false)],
        &[],
        &Births::new(),
    )
    .unwrap();
    let [line] = confirm.as_slice() else {
        panic!("{confirm:#?}");
    };
    let ids: Vec<&str> = line.split(" #").skip(1).map(|id| &id[..6]).collect();
    assert!(
        line.contains("different data than the version you approved: was previews"),
        "{line}"
    );
    assert_eq!(ids.len(), 2, "{line}");
    assert_ne!(ids[0], ids[1], "{line}");
}

/// A Server that doesn't answer may hold other data, so the mount prints in full, names
/// it and asks.
#[test]
fn a_server_that_doesnt_answer_keeps_a_mount_from_collapsing() {
    let base = files(Some(&previews()));
    let (_, confirm) = reviewed(
        &base,
        approved(&base),
        &[listed(&base, true, false)],
        &["web-2"],
        &Births::new(),
    )
    .unwrap();
    assert_eq!(confirm.len(), 1, "{confirm:#?}");
    assert!(confirm[0].contains("no answer from web-2"), "{confirm:#?}");
}

#[test]
fn a_server_whose_disk_is_full_is_named_with_freeing_space_not_removal() {
    let base = files(Some(&previews()));
    for (why, said) in [
        (
            crate::Unheard::DiskFull,
            "the disk is full on web-2. Free space there, then deploy again",
        ),
        (
            crate::Unheard::ReportedFull,
            "no answer from web-2, whose disk was nearly full when it last reported. If that's why, free space there",
        ),
    ] {
        let (_, confirm) = reviewed_unheard(
            &base,
            approved(&base),
            &[listed(&base, true, false)],
            vec![("web-2".to_owned(), why)],
            &Births::new(),
        )
        .unwrap();
        assert_eq!(confirm.len(), 1, "{confirm:#?}");
        assert!(confirm[0].contains(said), "{confirm:#?}");
        assert!(!confirm[0].contains("server rm"), "{confirm:#?}");
        assert!(!confirm[0].contains("forget"), "{confirm:#?}");
    }
}

#[test]
fn a_new_volume_at_a_target_that_held_data_asks() {
    let base = files(Some(&previews()));
    let fresh = thumbs(5);
    let minted = Births::from([(declared(), fresh.clone())]);
    let (_, confirm) = reviewed(
        &files(Some(&fresh)),
        approved(&base),
        &[listed(&base, true, false)],
        &[],
        &minted,
    )
    .unwrap();
    assert_eq!(confirm.len(), 1, "{confirm:#?}");
    assert!(
        confirm[0].contains("a new volume in place of the data at /srv/previews"),
        "{confirm:#?}"
    );
}

/// Data from before births needs a version that mounts it with no birth, or a listed
/// Container that uses it. A name no one uses, such as a new Volume Cloud left out of
/// `unborn`, is refused.
#[test]
fn legacy_data_passes_only_on_an_approved_version_or_a_listed_container() {
    let legacy = files(None);
    let none = Births::new();
    for before in [Before::New, Before::Unknown(Unknown::NoRecord)] {
        let refused = reviewed(&legacy, before, &[], &[], &none);
        assert!(
            matches!(refused, Err(BirthError::Legacy { .. })),
            "{refused:?}"
        );
    }
    let db = listed(&named(legacy.clone(), "db"), true, true);
    let (_, confirm) = reviewed(&legacy, Before::New, &[db], &[], &none).unwrap();
    assert_eq!(confirm.len(), 1, "{confirm:#?}");
    assert!(confirm[0].contains(", that db uses now"), "{confirm:#?}");
    let mine = listed(&legacy, true, true);
    let (lines, confirm) = reviewed(&legacy, approved(&legacy), &[mine], &[], &none).unwrap();
    assert!(confirm.is_empty(), "{confirm:#?}");
    assert!(lines[0].starts_with("1 volume keeps"), "{lines:#?}");
    let unbirthed = reviewed(
        &legacy,
        approved(&files(Some(&previews()))),
        &[],
        &[],
        &none,
    );
    assert!(
        matches!(
            unbirthed,
            Err(BirthError::Legacy {
                why: Unvouched::Unbirthed,
                ..
            })
        ),
        "{unbirthed:?}"
    );
}

#[test]
fn a_first_attach_names_the_service_that_uses_the_data_or_says_none_does() {
    let born = files(Some(&previews()));
    let none = Births::new();
    let db = listed(&named(born.clone(), "db"), true, false);
    let (_, confirm) = reviewed(&born, Before::New, &[db], &[], &none).unwrap();
    assert!(confirm[0].contains(", that db uses now"), "{confirm:#?}");
    let (_, confirm) = reviewed(&born, Before::New, &[], &[], &none).unwrap();
    assert!(
        confirm[0].contains(", that no server lists a container using"),
        "{confirm:#?}"
    );
}

/// A new volume that takes the path of a bind mount hides the host's files there, so it
/// asks, whether the approved version or a listed Container holds that path.
#[test]
fn a_new_volume_in_place_of_a_bind_mount_asks() {
    let bound = mounting(
        json!({"kind": "bind", "machine_path": "/srv/web"}),
        json!({"volume": "data", "target": "/srv/previews"}),
    );
    let fresh = thumbs(5);
    let minted = Births::from([(declared(), fresh.clone())]);
    for (before, containers) in [
        (approved(&bound), vec![]),
        (Before::New, vec![listed(&bound, true, false)]),
    ] {
        let (_, confirm) =
            reviewed(&files(Some(&fresh)), before, &containers, &[], &minted).unwrap();
        assert!(
            confirm.first().is_some_and(
                |line| line.contains("a new volume in place of the data at /srv/previews")
            ),
            "{confirm:#?}"
        );
    }
}

/// A Volume's data lives where its Service runs, so the approval that moves the Service
/// to another region says it moves the Volume, and one kept in no region says so.
#[test]
fn a_region_change_of_a_volumes_service_says_where_its_volume_goes() {
    let anywhere = files(Some(&previews()));
    let mut in_fsn = anywhere.clone();
    in_fsn
        .placement
        .constraints
        .insert(crate::Region::parse("fsn").unwrap().constraint());
    let region = |spec: &RequestedServiceSpec, base: &RequestedServiceSpec| {
        let before = BTreeMap::from([(spec.name.clone(), approved(base))]);
        let mounts = Mounts {
            namespace: &APP,
            volumes: &planned("previews", false),
            minted: &Births::new(),
            now: at(MADE + 16 * DAY),
            against: Some(Against {
                before: &before,
                held: None,
            }),
        };
        mounts.region(spec).map(String::from)
    };
    assert_eq!(
        region(&in_fsn, &anywhere).as_deref(),
        Some("moves previews to fsn")
    );
    assert_eq!(
        region(&anywhere, &in_fsn).as_deref(),
        Some("moves previews to any region")
    );
    assert_eq!(region(&anywhere, &anywhere).as_deref(), Some("any region"));
    assert_eq!(region(&in_fsn, &in_fsn), None);
}

/// An ordinary Deploy of a Service a pull request edited mints, in its preview, the birth the
/// Namespace derives, so the Server admits the Volume and its origin reads as a preview's.
#[test]
fn a_deploy_into_a_preview_mints_the_preview_birth_whose_origin_is_tagged() {
    let preview = Namespace::parse("pv-1111111111111111-01234567-0000aaaa").unwrap();
    let mut target = vec![files(None)];
    let minted = mint(
        &mut target,
        (&preview, &planned("previews", true), None),
        at(MADE),
        |_| BirthNonce::from_bytes([7; 16]),
        |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    let birth = &minted[&declared()];
    assert!(birth.is_preview(), "{birth:?}");
    assert!(VolumeOrigin::of(birth).unwrap().is_preview());
    // A signer's random birth in the same preview is ordinary data, untagged.
    let signed = VolumeBirth {
        nonce: BirthNonce::from_bytes([7; 16]),
        ..birth.clone()
    };
    assert!(!VolumeOrigin::of(&signed).unwrap().is_preview());
    assert!(!VolumeOrigin::of(&previews()).unwrap().is_preview());
}

#[test]
fn a_move_mints_the_birth_that_continues_the_data_its_approved_version_mounted_there() {
    let old = VolumeBirth {
        namespace: namespace(),
        name: "previews".to_owned(),
        made_at: at(MADE),
        nonce: BirthNonce::from_bytes([1; 16]),
        adopts: None,
        first_on: None,
        restored: false,
    };
    let base = mounting(
        json!({"kind": "provisioned", "name": "vol-0", "maximum_bytes": 1024, "birth": old}),
        json!({"volume": "data", "target": "/srv/previews"}),
    );
    let before = BTreeMap::from([(
        base.name.clone(),
        Before::Approved(Approved::unchecked(base)),
    )]);
    let moved = BTreeMap::from([(
        declared(),
        PlannedVolume {
            name: "previews".to_owned(),
            unborn: true,
            moved: true,
        },
    )]);
    let signed = |volumes: &PlannedVolumes| {
        let mut target = vec![files(None)];
        let mut minted = mint(
            &mut target,
            (&namespace(), volumes, Some(&before)),
            at(MADE + DAY),
            |_| BirthNonce::from_bytes([7; 16]),
            |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
        )
        .unwrap();
        (minted.remove(&declared()).unwrap(), target)
    };
    let origin = VolumeOrigin::of(&old).unwrap();
    let (birth, target) = signed(&moved);
    let (fresh, unmoved) = signed(&planned("previews", true));

    assert!(birth.continues(&origin));
    assert_eq!(birth.first_on, None);
    assert!(fresh.first_on.is_some());
    assert!(!fresh.continues(&origin));
    let moves = super::moves(&target, &namespace(), &before);
    assert_eq!(moves.len(), 1, "{moves:?}");
    assert_eq!(moves[0].from.origin, origin);
    assert_eq!(moves[0].to.origin, VolumeOrigin::of(&birth).unwrap());
    assert!(super::moves(&unmoved, &namespace(), &before).is_empty());
}

#[test]
fn a_move_with_no_approved_version_to_carry_from_is_refused_before_anything_is_signed() {
    let moved = BTreeMap::from([(
        declared(),
        PlannedVolume {
            name: "previews".to_owned(),
            unborn: true,
            moved: true,
        },
    )]);
    let unapproved = BTreeMap::from([(
        ServiceName::parse("files").unwrap(),
        Before::Unknown(Unknown::NoRecord),
    )]);
    for before in [Some(&unapproved), None] {
        let mut target = vec![files(None)];
        let refused = mint(
            &mut target,
            (&namespace(), &moved, before),
            at(MADE),
            |_| BirthNonce::from_bytes([7; 16]),
            |_, _| Some(MachineId::parse("1".repeat(32)).unwrap()),
        );
        assert!(
            matches!(refused, Err(BirthError::Unmoved { ref path, .. }) if path == "/srv/previews"),
            "{refused:?}"
        );
    }
}

fn on(container: ContainerObservation, machine: char) -> ContainerObservation {
    let mut parts = serde_json::to_value(&container).unwrap();
    parts["machine_id"] = json!(machine.to_string().repeat(32));
    serde_json::from_value(parts).unwrap()
}

#[test]
fn legacy_data_one_server_lists_is_adopted_there_and_reads_as_before() {
    let legacy = files(None);
    let six = crate::MachineId::parse("6".repeat(32)).unwrap();
    let adopted = |spec: &RequestedServiceSpec,
                   volumes: &PlannedVolumes,
                   containers: &[ContainerObservation],
                   unheard: &[&str]| {
        let held = Held::of(
            &APP,
            containers,
            (unheard.iter())
                .map(|name| ((*name).to_owned(), crate::Unheard::NoAnswer))
                .collect(),
        );
        let mut target = spec.clone();
        let births = adopt(
            std::iter::once(&mut target),
            (&APP, volumes, Some(&held)),
            at(MADE),
            |_| BirthNonce::from_bytes([3; 16]),
        );
        (target, births)
    };
    let mine = listed(&legacy, true, true);
    let (target, births) = adopted(
        &legacy,
        &planned("previews", false),
        std::slice::from_ref(&mine),
        &[],
    );
    let birth = births.get(&declared()).expect("adopted");
    assert_eq!(birth.adopts, Some(six));
    assert_eq!(birth.name, "previews");
    assert_eq!(
        target.volume_graph().volumes()[0].source.birth(),
        Some(birth)
    );
    let (lines, confirm) = reviewed(
        &target,
        approved(&legacy),
        std::slice::from_ref(&mine),
        &[],
        &births,
    )
    .unwrap();
    assert!(confirm.is_empty(), "{confirm:#?}");
    assert!(lines[0].starts_with("1 volume keeps"), "{lines:#?}");
    let (_, confirm) = reviewed(
        &target,
        Before::New,
        std::slice::from_ref(&mine),
        &[],
        &births,
    )
    .unwrap();
    assert!(confirm[0].contains(LEGACY), "{confirm:#?}");

    let docker = mounting(
        json!({"kind": "ordinary", "name": "vol-1", "driver": {"name": "local"}}),
        json!({"volume": "data", "target": "/srv/previews"}),
    );
    for (spec, volumes, containers, unheard) in [
        (
            &legacy,
            planned("previews", true),
            vec![mine.clone()],
            vec![],
        ),
        (
            &legacy,
            planned("previews", false),
            vec![mine.clone()],
            vec!["web-2"],
        ),
        (&legacy, planned("previews", false), vec![], vec![]),
        (
            &legacy,
            planned("previews", false),
            vec![
                mine.clone(),
                on(listed(&named(legacy.clone(), "db"), false, true), '7'),
            ],
            vec![],
        ),
        (
            &legacy,
            planned("previews", false),
            vec![
                mine,
                listed(&named(files(Some(&previews())), "db"), true, false),
            ],
            vec![],
        ),
        (
            &docker,
            planned("previews", false),
            vec![listed(&docker, true, true)],
            vec![],
        ),
    ] {
        let (target, births) = adopted(spec, &volumes, &containers, &unheard);
        assert!(births.is_empty(), "{births:?}");
        assert_eq!(&target, spec);
    }
}

mod session_parent {
    use super::*;
    use crate::authority::{
        OwnSession, SessionGrant, SessionTerms, SignerKey,
        keys::Signer,
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    };

    const MINUTE: u64 = 60_000;
    const ISSUED: u64 = MADE;

    fn cluster() -> SealingPublicKey {
        SealingPublicKey::from_bytes([9; 32])
    }

    fn trusting(passkey: &Authenticator) -> TrustedKeys {
        TrustedKeys::new(
            [],
            [TrustedPasskey {
                passkey: passkey.passkey(),
                approved_by: PasskeyApprover::Server,
            }],
            [],
        )
    }

    fn in_session(
        passkey: &Authenticator,
        spec: &RequestedServiceSpec,
        signed_at: u64,
    ) -> Signed<ServiceVersion> {
        let browser = Signer::from_seed(&[21; 32]);
        let grant = Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
            cluster: cluster(),
            key: browser.public(),
            issued_at: at(ISSUED),
        }))
        .unwrap();
        let assertion = passkey.answer(&Answer {
            challenge: &grant.challenge(),
            ..HONEST
        });
        let version = ServiceVersion {
            cluster: cluster(),
            namespace: namespace(),
            service: spec.name.clone(),
            digest: PayloadDigest::of(spec, &namespace()).unwrap(),
            signed_at: at(signed_at),
            signer: SignerKey::Session(OwnSession::Session),
            proposal: None,
            forget_older: false,
            parent: None,
            from: None,
        };
        Signed::in_session(&version, &browser, grant.answered(assertion)).unwrap()
    }

    fn roster() -> (
        crate::authority::Member,
        Signer,
        crate::authority::ReceiptTrust,
    ) {
        let key = Signer::from_seed(&[1; 32]);
        let issuer = crate::authority::Member {
            id: crate::MachineId::parse("1".repeat(32)).unwrap(),
            public_key: crate::WireGuardPublicKey([1; 32]),
            waypost_key: crate::WaypostPublicKey(*key.public().as_bytes()),
            subnet: crate::MachineSubnet::parse("10.210.1.0/24").unwrap(),
        };
        let trust = crate::authority::ReceiptTrust {
            installation: crate::authority::Installation {
                root: issuer.id,
                network: "10.210.0.0/16".parse().unwrap(),
                cluster: cluster(),
            },
            issuers: vec![issuer.clone()],
        };
        (issuer, key, trust)
    }

    /// `statement` carrying a Server's admission receipt made at `admitted`.
    fn admitted(statement: &Signed<ServiceVersion>, admitted: u64) -> Signed<ServiceVersion> {
        let (issuer, key, trust) = roster();
        let mut carried = statement.clone();
        carried.admission = crate::authority::receipt::issue(
            crate::authority::Receipted::Admission {
                witness: crate::authority::SessionWitness::of(statement).unwrap(),
                version: crate::authority::VersionBodyDigest::of_body(&statement.body),
            },
            trust.installation,
            &issuer,
            &key,
            at(admitted),
        )
        .map(Box::new);
        carried
    }

    fn verified(
        passkey: &Authenticator,
        statement: &Signed<ServiceVersion>,
        spec: &RequestedServiceSpec,
    ) -> bool {
        Approved::verify(
            statement,
            spec.clone(),
            (&trusting(passkey), cluster()),
            (&namespace(), &spec.name),
            Some(&roster().2),
        )
        .is_some()
    }

    #[test]
    fn a_version_a_server_admitted_in_its_session_is_the_approved_parent_after_the_session_lapses()
    {
        let passkey = Authenticator::es256(4);
        let spec = files(None);
        let parent = in_session(&passkey, &spec, ISSUED + MINUTE);
        assert!(verified(
            &passkey,
            &admitted(&parent, ISSUED + 2 * MINUTE),
            &spec
        ));
    }

    #[test]
    fn a_session_signed_version_no_server_admitted_approves_nothing() {
        let passkey = Authenticator::es256(4);
        let spec = files(None);
        let parent = in_session(&passkey, &spec, ISSUED + MINUTE);
        assert!(!verified(&passkey, &parent, &spec));
        assert!(
            Approved::verify(
                &admitted(&parent, ISSUED + 2 * MINUTE),
                spec.clone(),
                (&trusting(&passkey), cluster()),
                (&namespace(), &spec.name),
                None,
            )
            .is_none(),
            "a receipt with no trusted roster proves nothing"
        );
    }

    #[test]
    fn an_admission_outside_the_session_or_a_version_signed_outside_it_approves_nothing() {
        let passkey = Authenticator::es256(4);
        let spec = files(None);
        let parent = in_session(&passkey, &spec, ISSUED + MINUTE);
        assert!(!verified(
            &passkey,
            &admitted(&parent, ISSUED + 16 * MINUTE),
            &spec
        ));
        let late = in_session(&passkey, &spec, ISSUED + 16 * MINUTE);
        assert!(!verified(
            &passkey,
            &admitted(&late, ISSUED + 2 * MINUTE),
            &spec
        ));
        assert!(!verified(
            &Authenticator::es256(5),
            &admitted(&parent, ISSUED + 2 * MINUTE),
            &spec
        ));
    }
}
