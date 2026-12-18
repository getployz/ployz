//! A Container a CI key admitted, started again after a person changed its grant.

use ployz_core::{
    Namespace, SealedScope, ServiceName, VolumeOrigin,
    authority::{
        Cap, CapSet, Grant, GrantKind, GrantVolume, KeyKind, KeyPlace, KeyPlaces, KeyScope,
        PasskeyApprover, PayloadDigest, PlaceService, SignerKey, TrustedGrant,
    },
};
use serde_json::{Value, json};

use super::super::rule_grant::tests::{Fixture, fixture};
use super::*;

const IMAGE: &str =
    "ployz-build/api@sha256:4444444444444444444444444444444444444444444444444444444444444444";

fn ci() -> ployz_core::authority::Signer {
    ployz_core::authority::Signer::from_seed(&[8; 32])
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn api() -> QualifiedService {
    QualifiedService::parse("app/api").unwrap()
}

/// `app/api`, opening a Shared value sealed for the fixture's Environment.
fn opening_shared(fixture: &Fixture) -> Value {
    json!({
        "name": "api",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": IMAGE,
            "pull_policy": "missing",
            "environment": {
                "DB_PASSWORD": fixture.sealing.seal("DB_PASSWORD", SealedScope::Shared, "pa55"),
            },
            "sealed_identity": fixture.sealing.identity,
        },
    })
}

fn birth() -> Value {
    json!({"namespace": "app", "name": "data", "made_at": 1_762_178_640_000_u64,
        "nonce": "00112233445566778899aabbccddeeff"})
}

/// `app/api`, mounting the Provisioned Volume `data`.
fn mounting_data() -> Value {
    json!({
        "name": "api",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": IMAGE, "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {"kind": "provisioned", "name": "data",
            "maximum_bytes": 1_073_741_824_u64, "birth": birth()}}],
        "mounts": [{"volume": "data", "target": "/data"}],
    })
}

fn data_entry() -> GrantVolume {
    GrantVolume {
        origin: VolumeOrigin::of(&serde_json::from_value(birth()).unwrap()).unwrap(),
        name: app().volume_name(&ployz_core::DockerVolumeName::parse("data").unwrap()),
    }
}

fn requested(spec: &Value) -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(spec.clone()).unwrap()
}

/// `spec` as a Machine is sent it, its Volumes scoped to `namespace`.
fn resolved(spec: &Value, namespace: &Namespace) -> ResolvedServiceSpec {
    let mut scoped = requested(spec);
    scoped.mount_graph = scoped.mount_graph.scope_to_namespace(namespace).unwrap();
    scoped
        .to_resolved(
            ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .unwrap()
}

fn want(spec: &Value) -> ContainerWant {
    let resolved = resolved(spec, &app());
    serde_json::from_value(
        json!({"state":"running", "rotation":"pending", "container":{"new":{
        "slot":{"namespace":"app", "service":"api", "kind":"service_container", "creation_key":"1"},
        "resolved_spec":resolved, "gen":1}}}),
    )
    .unwrap()
}

/// A CI grant over Namespace `app` of the fixture's Environment, or one Service of it,
/// set by a bundle issued at `issued`.
fn grant(
    fixture: &Fixture,
    service: Option<(uuid::Uuid, &str)>,
    volumes: Vec<GrantVolume>,
    issued: u64,
) -> TrustedGrant {
    TrustedGrant {
        grant: Grant {
            key: ci().public(),
            kind: GrantKind::Ci,
            scope: KeyScope {
                caps: CapSet::of(&[Cap::Spec]),
                places: KeyPlaces::Only(vec![KeyPlace {
                    environment: fixture.sealing.identity.environment,
                    namespace: app(),
                    service: service.map(|(id, name)| PlaceService {
                        id,
                        name: ServiceName::parse(name).unwrap(),
                    }),
                }]),
            },
            volumes,
            name: None,
            issued_at: Timestamp::from_millis(issued).unwrap(),
        },
        approved_by: PasskeyApprover::Server,
    }
}

/// Trust `grant`, over the grant its key holds when it holds one.
async fn trust(fixture: &Fixture, grant: TrustedGrant) {
    fixture
        .machine
        .owner
        .mutate(move |store| {
            let prior = store
                .record()
                .grants()
                .iter()
                .find(|held| held.grant.key == grant.grant.key)
                .map(|held| ployz_core::authority::Prior::Edit {
                    issued_at: held.grant.issued_at,
                });
            store
                .approve_grant(&crate::machine::KeyChangeHeld::for_test(), grant, prior)
                .unwrap()
        })
        .await
        .unwrap();
}

/// `spec` run from another image: what the person last approved before a CI edit.
fn approved(spec: &Value) -> Value {
    let mut approved = spec.clone();
    *approved.pointer_mut("/container/image").unwrap() = json!(
        "ployz-build/api@sha256:5555555555555555555555555555555555555555555555555555555555555555"
    );
    approved
}

/// A version of [`approved`] `spec` the fixture's Device signed at `at`, which a CI edit
/// of `spec` names as its parent.
fn root(
    fixture: &Fixture,
    spec: &Value,
    at: Timestamp,
    forget_older: bool,
) -> Signed<ServiceVersion> {
    version(fixture, &approved(spec), &fixture.signer, at, forget_older)
}

/// A version of `spec` in Namespace `app` the Device `signer` signed at `at`.
fn version(
    fixture: &Fixture,
    spec: &Value,
    signer: &ployz_core::authority::Signer,
    at: Timestamp,
    forget_older: bool,
) -> Signed<ServiceVersion> {
    let body = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(spec), &app()).unwrap(),
        signed_at: at,
        signer: SignerKey::Device(signer.public().into()),
        proposal: None,
        forget_older,
        parent: None,
        from: None,
    };
    Signed::sign(&body, signer).unwrap()
}

async fn admit_ci(
    fixture: &Fixture,
    spec: &Value,
    root: &Signed<ServiceVersion>,
    at: Timestamp,
) -> Result<AdmittedBy, Error> {
    let body = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(spec), &app()).unwrap(),
        signed_at: at,
        signer: SignerKey::Device(ci().public().into()),
        proposal: None,
        forget_older: false,
        parent: Some(root.open().unwrap().digest),
        from: Some(ployz_core::authority::Start::of(&requested(&approved(
            spec,
        )))),
    };
    let versions = [Signed::sign(&body, &ci()).unwrap(), root.clone()];
    let admitted = fixture
        .machine
        .clone()
        .at_operator_scope()
        .admit_spec(&want(spec), None, &versions, Admit::Record)
        .await?;
    Ok(admitted.expect("a creation").by().clone())
}

/// Admit `spec` under a CI edit of a version the person signed just now.
async fn admitted_by_ci(fixture: &Fixture, spec: &Value) -> AdmittedBy {
    let now = Timestamp::now();
    admit_ci(fixture, spec, &root(fixture, spec, now, false), now)
        .await
        .unwrap()
}

/// What `start_checked` decides for an Operator's start of a Container kept under `by`.
async fn start(fixture: &Fixture, by: &AdmittedBy) -> Result<(), AuthorityRefusal> {
    fixture
        .machine
        .standing()
        .admits(by, Error::ApprovalRecord)
        .await
        .unwrap()
}

fn out_of_scope(what: &'static str) -> AuthorityRefusal {
    AuthorityRefusal::OutOfScope {
        code: ci().public().code(),
        kind: KeyKind::Ci,
        what,
    }
}

#[tokio::test]
async fn a_kept_start_stops_once_the_grant_narrows_to_its_service_or_moves_to_another() {
    let fixture = fixture().await;
    let service = fixture.sealing.identity.service;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let kept = admitted_by_ci(&fixture, &opening_shared(&fixture)).await;
    assert_eq!(start(&fixture, &kept).await, Ok(()));

    trust(
        &fixture,
        grant(&fixture, Some((service, "api")), Vec::new(), 2),
    )
    .await;
    assert_eq!(
        start(&fixture, &kept).await,
        Err(out_of_scope("Sealed values outside its places")),
        "a Service place holds no Shared value it opened"
    );

    trust(&fixture, grant(&fixture, None, Vec::new(), 3)).await;
    assert_eq!(
        start(&fixture, &kept).await,
        Ok(()),
        "widened again by a person"
    );

    trust(
        &fixture,
        grant(&fixture, Some((service, "web")), Vec::new(), 4),
    )
    .await;
    assert_eq!(
        start(&fixture, &kept).await,
        Err(out_of_scope("a version of this Service"))
    );
}

#[tokio::test]
async fn a_ci_deploy_of_a_volume_its_grant_lacks_names_the_command_that_adds_it() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let now = Timestamp::now();
    let spec = mounting_data();
    let Err(Error::DeployRefused(refused)) =
        admit_ci(&fixture, &spec, &root(&fixture, &spec, now, false), now).await
    else {
        panic!("a CI key without the Volume's grant mounts it");
    };
    let code = ci().public().code();
    assert_eq!(
        super::refusal_text(&refused),
        format!(
            "The CI key {code} that approved this deploy may not mount api's volume data. To let it, a person runs ployz key scope {code} --add-volume api/data."
        )
    );
}

/// A rotation removes the old key once the new one is in place, and `key rm` removes a
/// leaked one. A Container only that key admitted no longer starts, and its refusal says
/// why and what heals it.
#[tokio::test]
async fn a_kept_start_after_its_key_is_removed_says_the_key_went_and_to_deploy_again() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let kept = admitted_by_ci(&fixture, &opening_shared(&fixture)).await;
    assert_eq!(start(&fixture, &kept).await, Ok(()));

    remove_ci(&fixture).await;
    let refused = start(&fixture, &kept).await.unwrap_err();
    assert_eq!(
        super::refusal_text(&refused),
        "The key that approved this was rotated or removed; deploy again."
    );
}

/// A CI edit that runs exactly the spec a person signed still starts once the CI key is
/// removed: the person signed this very spec.
#[tokio::test]
async fn a_kept_start_of_the_spec_a_person_signed_survives_its_key_removal() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let kept = admitted_by_ci(&fixture, &approved(&opening_shared(&fixture))).await;

    remove_ci(&fixture).await;
    assert_eq!(start(&fixture, &kept).await, Ok(()));
}

async fn remove_ci(fixture: &Fixture) {
    fixture
        .machine
        .owner
        .mutate(|store| {
            store
                .remove_key(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ployz_core::authority::KeyRef::Signing {
                        key: ci().public().into(),
                    },
                )
                .unwrap()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_kept_start_stops_once_the_grant_drops_its_volume() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, vec![data_entry()], 1)).await;
    let kept = admitted_by_ci(&fixture, &mounting_data()).await;
    assert_eq!(start(&fixture, &kept).await, Ok(()));

    trust(&fixture, grant(&fixture, None, Vec::new(), 2)).await;
    assert_eq!(
        start(&fixture, &kept).await,
        Err(AuthorityRefusal::VolumeNotGranted {
            code: ci().public().code(),
            kind: KeyKind::Ci,
            volume: data_entry().name,
            named: None,
        })
    );
}

#[tokio::test]
async fn a_container_kept_before_its_reach_starts_for_a_device_but_not_a_grant() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let kept_by = |key: ployz_core::authority::SigningPublicKey| AdmittedBy::Keys {
        service: api(),
        keys: vec![(KeptKey::Device(key), Timestamp::now())],
        reach: None,
    };

    assert_eq!(
        start(&fixture, &kept_by(fixture.signer.public())).await,
        Ok(())
    );
    assert_eq!(
        start(&fixture, &kept_by(ci().public())).await,
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::KeptReach
        })
    );
}

#[tokio::test]
async fn a_ci_edit_is_forgotten_with_the_version_it_edits_even_when_signed_after_the_forget() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let spec = opening_shared(&fixture);
    let now = Timestamp::now().as_millis();
    let at = |ago: u64| Timestamp::from_millis(now - ago).unwrap();
    let old_root = root(&fixture, &spec, at(60_000), false);
    let forget = root(&fixture, &spec, at(30_000), true);
    fixture
        .machine
        .clone()
        .at_operator_scope()
        .admit_spec(
            &want(&approved(&spec)),
            None,
            std::slice::from_ref(&forget),
            Admit::Record,
        )
        .await
        .unwrap();

    let refused = admit_ci(&fixture, &spec, &old_root, at(0)).await;
    assert!(
        matches!(
            refused,
            Err(Error::DeployRefused(AuthorityRefusal::Forgotten { floor })) if floor == at(30_000)
        ),
        "{refused:?}"
    );

    let AdmittedBy::Keys { keys, .. } = admit_ci(&fixture, &spec, &forget, at(0)).await.unwrap()
    else {
        panic!("kept under keys");
    };
    assert_eq!(keys, vec![(KeptKey::Device(ci().public()), at(30_000))]);
}

/// A Move's Create in Namespace `app` of `resolved_spec`, carrying `versions`.
fn create(resolved_spec: &ResolvedServiceSpec, versions: &[Signed<ServiceVersion>]) -> Start {
    serde_json::from_value(json!({"kind": "create", "namespace": "app",
        "resolved_spec": resolved_spec, "creation_key": "move-1", "gen": 2,
        "rotation": "pending", "versions": versions}))
    .unwrap()
}

/// `start` asked only as a check.
fn checking(mut start: Start) -> Start {
    if let Start::Create { check, .. } = &mut start {
        *check = true;
    }
    start
}

/// What an Operator's start of `start` on Volume `volume` is admitted under.
async fn start_on(
    machine: &LocalMachine,
    volume: &str,
    start: &Start,
) -> Result<AdmittedBy, AuthorityRefusal> {
    match machine
        .clone()
        .at_operator_scope()
        .admit_volume_start(&volume.parse().unwrap(), start)
        .await
    {
        Ok(admitted) => Ok(admitted.expect("a Create's admission").by().clone()),
        Err(Error::DeployRefused(refusal)) => Err(refusal),
        Err(error) => panic!("not a refusal: {error:?}"),
    }
}

fn mismatch(field: MismatchField) -> Result<AdmittedBy, AuthorityRefusal> {
    Err(AuthorityRefusal::Mismatch { field })
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture")]
async fn a_moved_volume_starts_only_the_signed_spec_that_mounts_it() {
    let fixture = fixture().await;
    let spec = mounting_data();
    let signed = [version(
        &fixture,
        &spec,
        &fixture.signer,
        Timestamp::now(),
        false,
    )];
    let start = create(&resolved(&spec, &app()), &signed);

    assert!(matches!(
        start_on(&fixture.machine, "app_data", &start).await,
        Ok(AdmittedBy::Keys { .. })
    ));
    assert_eq!(
        start_on(&fixture.machine, "app_logs", &start).await,
        mismatch(MismatchField::StartedVolume),
        "a signature of a spec opens no other Volume"
    );
    assert_eq!(
        start_on(
            &fixture.machine,
            "app_data",
            &create(&resolved(&approved(&spec), &app()), &signed)
        )
        .await,
        mismatch(MismatchField::Payload),
        "a changed field"
    );
    assert_eq!(
        start_on(
            &fixture.machine,
            "app_data",
            &create(&resolved(&spec, &app()), &[])
        )
        .await,
        mismatch(MismatchField::VolumeStart),
        "no versions"
    );

    let mut declared = spec.clone();
    declared["mounts"] = json!([]);
    let signed = [version(
        &fixture,
        &declared,
        &fixture.signer,
        Timestamp::now(),
        false,
    )];
    assert_eq!(
        start_on(
            &fixture.machine,
            "app_data",
            &create(&resolved(&declared, &app()), &signed)
        )
        .await,
        mismatch(MismatchField::StartedVolume),
        "a Volume the spec declares and doesn't mount"
    );
}

/// Environments share a Volume's name and differ by Namespace. A Legacy Volume has no birth
/// to tell them apart, only its physical name.
#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture")]
async fn a_signature_in_one_environment_opens_no_volume_of_the_same_name_in_another() {
    let fixture = fixture().await;
    let other = Namespace::parse("shop").unwrap();
    let mut legacy = mounting_data();
    legacy["volumes"][0]["source"]
        .as_object_mut()
        .unwrap()
        .remove("birth");
    for spec in [mounting_data(), legacy] {
        let signed = [version(
            &fixture,
            &spec,
            &fixture.signer,
            Timestamp::now(),
            false,
        )];
        assert_eq!(
            start_on(
                &fixture.machine,
                "shop_data",
                &create(&resolved(&spec, &app()), &signed)
            )
            .await,
            mismatch(MismatchField::StartedVolume)
        );
        assert_eq!(
            start_on(
                &fixture.machine,
                "shop_data",
                &create(&resolved(&spec, &other), &signed)
            )
            .await,
            mismatch(MismatchField::Payload),
            "the spec scoped to the other Environment's Volume is not the one signed"
        );
    }
}

#[tokio::test]
async fn a_moved_volume_starts_no_more_once_its_signer_is_removed() {
    let fixture = fixture().await;
    let laptop = ployz_core::authority::Signer::from_seed(&[9; 32]);
    let key = laptop.public();
    fixture
        .machine
        .owner
        .mutate(move |store| store.approve_device(key.into()).unwrap())
        .await
        .unwrap();
    let spec = mounting_data();
    let start = create(
        &resolved(&spec, &app()),
        &[version(&fixture, &spec, &laptop, Timestamp::now(), false)],
    );
    assert!(start_on(&fixture.machine, "app_data", &start).await.is_ok());

    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_key(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ployz_core::authority::KeyRef::Signing { key: key.into() },
                )
                .unwrap()
        })
        .await
        .unwrap();
    assert_eq!(
        start_on(&fixture.machine, "app_data", &start).await,
        Err(AuthorityRefusal::UnknownKey { key })
    );
}

/// Cloud asks before it cuts whether the destination would start the Move. The answer
/// must not raise a floor a forget carries, or the asking alone would stop older kept
/// Containers of the Service.
#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture")]
async fn a_checked_start_answers_as_a_start_and_keeps_nothing() {
    let fixture = fixture().await;
    let machine = fixture.machine.clone().with_zpool("true");
    let spec = mounting_data();
    let start = create(
        &resolved(&spec, &app()),
        &[version(
            &fixture,
            &spec,
            &fixture.signer,
            Timestamp::now(),
            true,
        )],
    );
    let floor = async || {
        fixture
            .machine
            .approvals
            .floor(
                fixture.cluster,
                &api(),
                Timestamp::now(),
                Error::ApprovalRecord,
            )
            .await
            .unwrap()
            .0
    };

    assert!(
        start_on(&machine, "app_data", &checking(start.clone()))
            .await
            .is_ok()
    );
    assert_eq!(floor().await, None);

    let mut placed = spec.clone();
    placed["placement"] = json!({"constraints": ["node.labels.region==eu"]});
    let elsewhere = checking(create(
        &resolved(&placed, &app()),
        &[version(
            &fixture,
            &placed,
            &fixture.signer,
            Timestamp::now(),
            false,
        )],
    ));
    let refused = machine
        .clone()
        .at_operator_scope()
        .admit_volume_start(&"app_data".parse().unwrap(), &elsewhere)
        .await;
    assert!(
        matches!(
            refused,
            Err(Error::Docker(
                crate::docker::Error::ServicePlacementMismatch
            ))
        ),
        "{refused:?}"
    );

    assert!(start_on(&machine, "app_data", &start).await.is_ok());
    assert!(floor().await.is_some(), "the start itself keeps the forget");
}

#[tokio::test]
async fn an_unsigned_create_under_a_name_that_ran_signed_is_refused() {
    let fixture = fixture().await;
    let (replicated, _server) = crate::corrosion::fake_cluster::store().await;
    let machine = fixture.machine.clone().with_cluster(Some((
        replicated.clone(),
        crate::corrosion::AdminClient::new("/no/such/admin.sock"),
    )));
    let plain = json!({
        "name": "api",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": IMAGE, "pull_policy": "missing"},
    });
    let operator = machine.clone().at_operator_scope();
    let socket = machine.clone().on_local_socket();
    let want = want(&plain);
    assert!(matches!(
        operator.admit_spec(&want, None, &[], Admit::Check).await,
        Err(Error::DeployRefused(AuthorityRefusal::NeedsSignature))
    ));
    assert!(matches!(
        socket
            .admit_spec(&want, None, &[], Admit::Check)
            .await
            .unwrap()
            .map(|admitted| admitted.by().clone()),
        Some(AdmittedBy::Local { .. })
    ));

    replicated.keep_signed_service(&api()).await.unwrap();
    assert!(matches!(
        socket.admit_spec(&want, None, &[], Admit::Check).await,
        Err(Error::DeployRefused(AuthorityRefusal::SignedName { ref service })) if *service == api()
    ));
}

/// Cloud asks the Server a Move would start a Writer on before it cuts. A preview's
/// Writer is refused there on any Server but its home, so no cut or promote runs for a
/// Container its create would refuse.
#[tokio::test]
async fn a_checked_start_of_another_servers_preview_is_refused_before_any_cut() {
    let fixture = fixture().await;
    let elsewhere = Namespace::parse("pv-0123456789abcdef-00000000-00c0ffee").unwrap();
    let start: Start = serde_json::from_value(json!({"kind": "create",
        "namespace": elsewhere, "resolved_spec": resolved(&mounting_data(), &elsewhere),
        "creation_key": "move-1", "gen": 2, "rotation": "pending", "versions": []}))
    .unwrap();
    let volume = format!("{elsewhere}_data");
    for start in [checking(start.clone()), start] {
        let refused = fixture
            .machine
            .admit_volume_start(&volume.parse().unwrap(), &start)
            .await;
        assert!(
            matches!(
                refused,
                Err(Error::PreviewRefused(
                    ployz_core::PreviewRefusal::Elsewhere { .. }
                ))
            ),
            "{refused:?}"
        );
    }
}

/// A Trash entry holding another Server's preview's data is never put back here: the
/// plugin is asked for no restore at all.
#[tokio::test]
async fn a_trash_restore_of_another_servers_preview_changes_nothing() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("preview-trash");
    std::fs::create_dir_all(&dir.0).unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let id = "a".repeat(26);
    plugin.reply(
        crate::volume_copy::TRASH_LIST_ROUTE,
        json!({"Ok": {"entries": [{"id": id, "place": "root",
            "name": "pv-0123456789abcdef-00000000-00c0ffee_data", "trashed_at": 0,
            "expires_at": 0, "used_bytes": 0}]}}),
    );
    plugin.reply(
        crate::volume_copy::TRASH_RESTORE_ROUTE,
        json!({"Ok": {"id": id, "name": "pv-0123456789abcdef-00000000-00c0ffee_data",
            "place": "root"}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture.machine.clone().with_plugin(served);
    let request = ployz_core::RestoreTrashRequest {
        id: ployz_core::TrashId::parse(&id).unwrap(),
        promote: false,
        replace: None,
        approval: None,
    };
    let refused = machine.restore_trash(&request).await;
    assert!(
        matches!(refused, Err(Error::PreviewRefused(_))),
        "{refused:?}"
    );
    let calls = plugin.calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .all(|(route, _)| route != crate::volume_copy::TRASH_RESTORE_ROUTE),
        "{calls:?}"
    );
}

/// An entry the Trash lists as unreadable, or not at all, could hold any Server's preview,
/// so its restore never reaches the plugin.
#[tokio::test]
async fn a_trash_restore_of_an_entry_not_listed_readable_changes_nothing() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("preview-trash-unread");
    std::fs::create_dir_all(&dir.0).unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let id = "b".repeat(26);
    plugin.reply(
        crate::volume_copy::TRASH_LIST_ROUTE,
        json!({"Ok": {"entries": []}}),
    );
    plugin.reply(
        crate::volume_copy::TRASH_RESTORE_ROUTE,
        json!({"Ok": {"id": id, "name": "pv-0123456789abcdef-00000000-00c0ffee_data",
            "place": "root"}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture.machine.clone().with_plugin(served);
    let request = ployz_core::RestoreTrashRequest {
        id: ployz_core::TrashId::parse(&id).unwrap(),
        promote: false,
        replace: None,
        approval: None,
    };
    let refused = machine.restore_trash(&request).await;
    assert!(
        matches!(
            refused,
            Err(Error::PreviewRefused(
                ployz_core::PreviewRefusal::UnreadTrash { .. }
            ))
        ),
        "{refused:?}"
    );
    let calls = plugin.calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .all(|(route, _)| route != crate::volume_copy::TRASH_RESTORE_ROUTE),
        "{calls:?}"
    );
}

async fn replace_on_a_held_baton(
    restore: Value,
) -> (
    Result<ployz_core::TrashRestored, Error>,
    Vec<ployz_core::baton::Mount<ployz_core::baton::MachineIds>>,
    ployz_core::baton::Number,
) {
    use ployz_core::baton::{Held, MachineIds, Mount, Number, Record, ServiceBirth};
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("replace-trash");
    std::fs::create_dir_all(&dir.0).unwrap();
    let name = ployz_core::DockerVolumeName::parse("app_data").unwrap();
    let origin = VolumeOrigin::legacy(&name);
    let other = VolumeOrigin::legacy(&ployz_core::DockerVolumeName::parse("app_logs").unwrap());
    let (runtime, _docker) =
        crate::docker::test_support::fake_runtime_with(Default::default()).await;
    let birth = ServiceBirth {
        namespace: app(),
        made_at: ployz_core::authority::Timestamp::from_millis(1).unwrap(),
        nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
    };
    let held: Record<MachineIds> = Record::Held(Held {
        never_started: false,
        number: Number(4),
        branch: None,
        owner: ployz_core::DeploymentLogId::parse("r1").unwrap(),
        volumes: vec![
            Mount {
                volume: origin,
                point: Some(ployz_core::SnapshotGuid::new(9)),
            },
            Mount {
                volume: other,
                point: Some(ployz_core::SnapshotGuid::new(5)),
            },
        ],
        started: Vec::new(),
        skipped: Vec::new(),
        fault: None,
        served: true,
        service: None,
        moved: false,
    });
    runtime.lifecycle().keep_baton(&birth, &held).await.unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let id = "c".repeat(26);
    plugin.reply(
        crate::volume_copy::TRASH_LIST_ROUTE,
        json!({"Ok": {"entries": [{"id": id, "place": "root", "name": name,
            "origin": origin, "trashed_at": 0, "expires_at": 0, "used_bytes": 0}]}}),
    );
    plugin.reply(crate::volume_copy::TRASH_RESTORE_ROUTE, restore);
    plugin.reply(
        crate::volume_copy::SNAPSHOT_TAKE_ROUTE,
        json!({"Ok": {"taken": "77", "newest": "77"}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_containers(Some(runtime.clone()))
        .with_plugin(served);
    let request = ployz_core::RestoreTrashRequest {
        id: ployz_core::TrashId::parse(&id).unwrap(),
        promote: true,
        replace: Some(ployz_core::Replace::Empty),
        approval: None,
    };
    let restored = machine.restore_trash(&request).await;
    let batons = runtime.lifecycle().batons().await.unwrap();
    let Some(Record::Held(kept)) =
        crate::docker::baton_gate::naming(&batons, &[origin]).map(|kept| kept.record.clone())
    else {
        panic!("{batons:?}");
    };
    (restored, kept.volumes, kept.number)
}

#[tokio::test]
async fn a_replace_fixes_the_baton_on_the_data_it_put_back_and_only_once_it_landed() {
    use ployz_core::SnapshotGuid;
    let name = ployz_core::DockerVolumeName::parse("app_data").unwrap();
    let points = |volumes: &[ployz_core::baton::Mount<_>]| -> Vec<Option<SnapshotGuid>> {
        volumes.iter().map(|mount| mount.point).collect()
    };
    let (restored, volumes, number) = replace_on_a_held_baton(json!({"Ok": {
        "id": "c".repeat(26), "name": name, "place": "root",
        "state": {"kind": "restored", "epoch": 1}, "replaced": "d".repeat(26)}}))
    .await;
    assert!(restored.is_ok(), "{restored:?}");
    assert_eq!(number, ployz_core::baton::Number(4));
    assert_eq!(
        points(&volumes),
        [Some(SnapshotGuid::new(77)), Some(SnapshotGuid::new(5))]
    );
    let (restored, volumes, _) = replace_on_a_held_baton(json!({"Ok": {
        "id": "c".repeat(26), "name": name, "place": "root",
        "state": {"kind": "pinned", "epoch": 1}}}))
    .await;
    assert!(restored.is_ok(), "{restored:?}");
    assert_eq!(
        points(&volumes),
        [Some(SnapshotGuid::new(9)), Some(SnapshotGuid::new(5))]
    );
    let (restored, volumes, _) = replace_on_a_held_baton(
        json!({"Err": {"code": "conflict", "message": "a Container uses it", "details": null}}),
    )
    .await;
    assert!(restored.is_err());
    assert_eq!(
        points(&volumes),
        [Some(SnapshotGuid::new(9)), Some(SnapshotGuid::new(5))]
    );
}

/// A Device's approval to empty `ids` in the Trash of `machine`, signed just now.
fn trash_approval(
    fixture: &Fixture,
    machine: ployz_core::MachineId,
    ids: &[ployz_core::TrashId],
) -> Signed<ployz_core::authority::TrashApproval> {
    let body = ployz_core::authority::TrashApproval::drafted(&ployz_core::authority::TrashTerms {
        cluster: fixture.cluster,
        machine,
        action: ployz_core::authority::TrashAction::Empty,
        ids: ids.to_vec(),
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(fixture.signer.public().into()),
    });
    Signed::sign(&body, &fixture.signer).unwrap()
}

/// An Operator empties only the entries a person approved on this Server: no approval, an
/// approval of other entries or of another Server reaches no plugin, and the approved one does.
#[tokio::test]
async fn an_operators_trash_empty_takes_only_an_approval_of_those_entries_here() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("trash-approval");
    std::fs::create_dir_all(&dir.0).unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let picked = ployz_core::TrashId::parse("a".repeat(26)).unwrap();
    let other = ployz_core::TrashId::parse("b".repeat(26)).unwrap();
    plugin.reply(
        crate::volume_copy::TRASH_EMPTY_ROUTE,
        json!({"Ok": {"emptied": [picked.to_string()]}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_plugin(served)
        .at_operator_scope();
    let here = fixture.machine.record().id();
    let elsewhere = ployz_core::MachineId::parse("5".repeat(32)).unwrap();
    let empty = |approval| ployz_core::EmptyTrashRequest {
        ids: vec![picked],
        bulk: false,
        approval,
    };
    for (approval, field) in [
        (None, None),
        (
            Some(trash_approval(&fixture, here, &[picked, other])),
            Some(ployz_core::authority::MismatchField::TrashEntries),
        ),
        (
            Some(trash_approval(&fixture, elsewhere, &[picked])),
            Some(ployz_core::authority::MismatchField::ThisMachine),
        ),
    ] {
        let refused = machine.empty_trash(&empty(approval)).await;
        match field {
            None => assert!(
                matches!(
                    refused,
                    Err(Error::TrashRefused(AuthorityRefusal::Unsigned { .. }))
                ),
                "{refused:?}"
            ),
            Some(field) => assert!(
                matches!(refused, Err(Error::TrashRefused(AuthorityRefusal::Mismatch { field: got })) if got == field),
                "{refused:?}"
            ),
        }
    }
    assert!(plugin.calls.lock().unwrap().is_empty());
    let emptied = machine
        .empty_trash(&empty(Some(trash_approval(&fixture, here, &[picked]))))
        .await
        .unwrap();
    assert_eq!(emptied.emptied, vec![picked]);
}

#[tokio::test]
async fn an_operators_forget_takes_only_an_approval_of_that_servers_removal() {
    let fixture = fixture().await;
    let operator = fixture.machine.clone().at_operator_scope();
    let leaving = ployz_core::MachineId::parse("5".repeat(32)).unwrap();
    let other = ployz_core::MachineId::parse("6".repeat(32)).unwrap();
    let approval = |machine| {
        let body =
            ployz_core::authority::RemovalApproval::drafted(&ployz_core::authority::RemovalTerms {
                cluster: fixture.cluster,
                machine,
                operation: ployz_core::OperationId::random(),
                issued_at: Timestamp::now(),
                signer: SignerKey::Device(fixture.signer.public().into()),
            });
        Signed::sign(&body, &fixture.signer).unwrap()
    };
    let forget = |approval| ployz_core::ForgetRequest {
        machine_id: leaving,
        approval,
    };
    let unsigned = operator.forget(forget(None)).await;
    assert!(
        matches!(
            unsigned,
            Err(Error::RemovalRefused(AuthorityRefusal::Unsigned { .. }))
        ),
        "{unsigned:?}"
    );
    let elsewhere = operator.forget(forget(Some(approval(other)))).await;
    assert!(
        matches!(
            elsewhere,
            Err(Error::RemovalRefused(AuthorityRefusal::Mismatch {
                field: ployz_core::authority::MismatchField::Machine
            }))
        ),
        "{elsewhere:?}"
    );
    for admitted in [
        operator.forget(forget(Some(approval(leaving)))).await,
        fixture.machine.forget(forget(None)).await,
    ] {
        assert!(
            !matches!(admitted, Err(Error::RemovalRefused(_))),
            "{admitted:?}"
        );
    }
}

#[test]
fn a_container_admitted_free_before_every_create_was_signed_still_reads() {
    let by: AdmittedBy = serde_json::from_value(json!({"by": "free"})).unwrap();
    assert_eq!(by, AdmittedBy::Legacy);
}

fn browser() -> ployz_core::authority::Signer {
    ployz_core::authority::Signer::from_seed(&[31; 32])
}

fn session(fixture: &Fixture, issued_at: Timestamp) -> Signed<ployz_core::authority::SessionGrant> {
    use ployz_core::authority::{SessionGrant, SessionTerms};
    let grant = Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
        cluster: fixture.cluster,
        key: browser().public(),
        issued_at,
    }))
    .unwrap();
    let assertion = super::super::rule_grant::tests::answer(&grant.challenge());
    grant.answered(assertion)
}

async fn floor_clock(fixture: &Fixture, at: Timestamp) {
    fixture
        .machine
        .approvals
        .observed_now(move || at)
        .await
        .unwrap();
}

async fn remove_passkey(fixture: &Fixture) {
    let key = super::super::rule_grant::tests::passkey()
        .passkey
        .public_key;
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_key(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ployz_core::authority::KeyRef::Passkey { key },
                )
                .unwrap()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_session_deploy_is_kept_under_its_passkey_and_outlives_the_window() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let now = Timestamp::now();
    let body = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(&spec), &app()).unwrap(),
        signed_at: now,
        signer: SignerKey::Session(ployz_core::authority::OwnSession::Session),
        proposal: None,
        forget_older: false,
        parent: None,
        from: None,
    };
    let versions = [Signed::in_session(&body, &browser(), session(&fixture, now)).unwrap()];
    let operator = fixture.machine.clone().at_operator_scope();
    let wanted = want(&spec);
    let admit = || operator.admit_spec(&wanted, None, &versions, Admit::Record);
    let kept = admit().await.unwrap().expect("a creation").by().clone();
    let passkey = super::super::rule_grant::tests::passkey().passkey.code();
    assert!(
        matches!(&kept, AdmittedBy::Keys { keys, .. } if keys.as_slice() == [(KeptKey::Passkey(passkey), now)]),
        "{kept:?}"
    );

    floor_clock(&fixture, now.plus(16 * 60 * 1000)).await;
    assert!(
        matches!(
            admit().await,
            Err(Error::DeployRefused(AuthorityRefusal::Expired))
        ),
        "a clock turned back to the window doesn't reopen it"
    );
    assert_eq!(start(&fixture, &kept).await, Ok(()));

    remove_passkey(&fixture).await;
    assert!(start(&fixture, &kept).await.is_err());
}

#[tokio::test]
async fn an_ended_session_removes_no_server_and_its_end_resends_harmlessly() {
    use ployz_core::authority::{
        EndSession, GrantDigest, OwnSession, RemovalApproval, RemovalTerms,
    };
    let fixture = fixture().await;
    let operator = fixture.machine.clone().at_operator_scope();
    let now = Timestamp::now();
    let grant = session(&fixture, now);
    let leaving = ployz_core::MachineId::parse("5".repeat(32)).unwrap();
    let approval = RemovalApproval::drafted(&RemovalTerms {
        cluster: fixture.cluster,
        machine: leaving,
        operation: ployz_core::OperationId::random(),
        issued_at: now,
        signer: SignerKey::Session(OwnSession::Session),
    });
    let forget = || ployz_core::ForgetRequest {
        machine_id: leaving,
        approval: Some(Signed::in_session(&approval, &browser(), grant.clone()).unwrap()),
    };
    let first = operator.forget(forget()).await;
    assert!(!matches!(first, Err(Error::RemovalRefused(_))), "{first:?}");

    let end = ployz_core::EndSessionRequest {
        end: Signed::in_session(
            &EndSession {
                grant: GrantDigest::of(&grant),
                signer: OwnSession::Session,
            },
            &browser(),
            grant.clone(),
        )
        .unwrap(),
    };
    for _ in 0..2 {
        assert_eq!(
            operator.end_session(end.clone()).await.unwrap(),
            ployz_core::SessionEnded::Ended
        );
    }
    let later = operator.forget(forget()).await;
    assert!(
        matches!(
            later,
            Err(Error::RemovalRefused(AuthorityRefusal::SessionEnded))
        ),
        "{later:?}"
    );
}

#[tokio::test]
async fn a_removal_a_member_admitted_live_still_removes_after_its_session_ends() {
    use ployz_core::authority::{OwnSession, RemovalApproval, RemovalTerms};
    let fixture = fixture().await;
    let (replicated, _server) = crate::corrosion::fake_cluster::store().await;
    let machine = fixture.machine.clone().with_cluster(Some((
        replicated,
        crate::corrosion::AdminClient::new("/no/admin"),
    )));
    let operator = machine.at_operator_scope();
    let now = Timestamp::now();
    let grant = session(&fixture, now);
    let removal = |machine: &str| {
        let approval = RemovalApproval::drafted(&RemovalTerms {
            cluster: fixture.cluster,
            machine: ployz_core::MachineId::parse(machine.repeat(32)).unwrap(),
            operation: ployz_core::OperationId::random(),
            issued_at: now,
            signer: SignerKey::Session(OwnSession::Session),
        });
        ployz_core::ForgetRequest {
            machine_id: ployz_core::MachineId::parse(machine.repeat(32)).unwrap(),
            approval: Some(Signed::in_session(&approval, &browser(), grant.clone()).unwrap()),
        }
    };
    let (seen, unseen) = (removal("5"), removal("6"));
    let first = operator.forget(seen.clone()).await;
    assert!(!matches!(first, Err(Error::RemovalRefused(_))), "{first:?}");

    end(&operator, &grant).await;
    let again = operator.forget(seen).await;
    assert!(
        !matches!(again, Err(Error::RemovalRefused(_))),
        "a Member saw it while the session was live: {again:?}"
    );
    assert!(matches!(
        operator.forget(unseen).await,
        Err(Error::RemovalRefused(AuthorityRefusal::SessionEnded))
    ));
}

fn session_version(
    fixture: &Fixture,
    spec: &Value,
    grant: Signed<ployz_core::authority::SessionGrant>,
    at: Timestamp,
) -> Signed<ServiceVersion> {
    let body = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(spec), &app()).unwrap(),
        signed_at: at,
        signer: SignerKey::Session(ployz_core::authority::OwnSession::Session),
        proposal: None,
        forget_older: false,
        parent: None,
        from: None,
    };
    Signed::in_session(&body, &browser(), grant).unwrap()
}

async fn end(operator: &LocalMachine, grant: &Signed<ployz_core::authority::SessionGrant>) {
    use ployz_core::authority::{EndSession, GrantDigest, OwnSession};
    let end = ployz_core::EndSessionRequest {
        end: Signed::in_session(
            &EndSession {
                grant: GrantDigest::of(grant),
                signer: OwnSession::Session,
            },
            &browser(),
            grant.clone(),
        )
        .unwrap(),
    };
    assert_eq!(
        operator.end_session(end).await.unwrap(),
        ployz_core::SessionEnded::Ended
    );
}

#[tokio::test]
async fn a_version_admitted_in_its_session_is_placed_again_after_it_ends_and_a_replay_is_not() {
    let fixture = fixture().await;
    let (replicated, _server) = crate::corrosion::fake_cluster::store().await;
    let machine = fixture.machine.clone().with_cluster(Some((
        replicated,
        crate::corrosion::AdminClient::new("/no/admin"),
    )));
    let operator = machine.at_operator_scope();
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let now = Timestamp::now();
    let grant = session(&fixture, now);
    let admitted = [session_version(&fixture, &spec, grant.clone(), now)];
    let replayed = [session_version(&fixture, &spec, grant.clone(), now.plus(1))];
    let mut other = spec.clone();
    *other.pointer_mut("/container/environment").unwrap() = json!({"MODE": "other"});
    let unrelated = session_version(&fixture, &other, grant.clone(), now);
    let admit_as = |wanted: ContainerWant, versions: &[Signed<ServiceVersion>]| {
        let versions = versions.to_vec();
        let operator = operator.clone();
        async move {
            operator
                .admit_spec(&wanted, None, &versions, Admit::Record)
                .await
        }
    };
    let admit = |versions: &[Signed<ServiceVersion>]| admit_as(wanted.clone(), versions);
    admit(&[admitted[0].clone(), unrelated.clone()])
        .await
        .unwrap();

    end(&operator, &grant).await;
    let asked = [&admitted[0], &replayed[0]]
        .map(|version| ployz_core::authority::SessionAdmission::of(version).unwrap());
    let answered = operator
        .admitted_versions(ployz_core::AdmittedVersionsRequest {
            versions: asked.to_vec(),
        })
        .await
        .unwrap()
        .admitted_at;
    assert!(
        matches!(answered[..], [Some(_), None]),
        "the version admitted while live, and not its replay: {answered:?}"
    );
    let placed = admit(&admitted).await;
    assert!(placed.is_ok(), "{placed:?}");
    assert!(
        matches!(
            admit(&replayed).await,
            Err(Error::DeployRefused(AuthorityRefusal::SessionEnded))
        ),
        "a version no Member admitted while the session was live"
    );
    let rode = admit_as(want(&other), &[unrelated]).await;
    assert!(
        matches!(
            rode,
            Err(Error::DeployRefused(AuthorityRefusal::SessionEnded))
        ),
        "a version that rode beside an admitted one but admitted nothing itself: {rode:?}"
    );

    floor_clock(&fixture, now.plus(16 * 60 * 1000)).await;
    let placed = admit(&admitted).await;
    assert!(placed.is_ok(), "{placed:?}");
    assert!(admit(&replayed).await.is_err());
}

#[tokio::test]
async fn a_deploy_signed_again_after_a_session_lapsed_admits_beside_the_lapsed_version() {
    let fixture = fixture().await;
    let (replicated, _server) = crate::corrosion::fake_cluster::store().await;
    let machine = fixture.machine.clone().with_cluster(Some((
        replicated,
        crate::corrosion::AdminClient::new("/no/admin"),
    )));
    let operator = machine.at_operator_scope();
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let admit = |versions: Vec<Signed<ServiceVersion>>| {
        let (operator, wanted) = (operator.clone(), wanted.clone());
        async move {
            operator
                .admit_spec(&wanted, None, &versions, Admit::Record)
                .await
        }
    };
    let now = Timestamp::now();
    let first = session_version(&fixture, &spec, session(&fixture, now), now);
    let admitted = session_version(&fixture, &spec, session(&fixture, now.plus(1)), now.plus(1));
    admit(vec![admitted.clone()]).await.unwrap();

    let later = now.plus(16 * 60 * 1000);
    floor_clock(&fixture, later).await;
    assert!(
        matches!(
            admit(vec![first.clone()]).await,
            Err(Error::DeployRefused(AuthorityRefusal::Expired))
        ),
        "a lapsed version no Member admitted stays refused alone"
    );
    let seen = session_version(&fixture, &spec, session(&fixture, now.plus(2)), now.plus(2));
    let late = session_version(&fixture, &spec, session(&fixture, now.plus(3)), now.plus(3));
    let witness = |version: &Signed<ServiceVersion>| {
        ployz_core::authority::SessionWitness::of(version).unwrap()
    };
    operator
        .keep_witnesses(&[witness(&seen)], now.plus(4))
        .await;
    operator.keep_witnesses(&[witness(&late)], later).await;
    let placed = admit(vec![seen]).await;
    assert!(
        placed.is_ok(),
        "a Member saw it signed while the session was live: {placed:?}"
    );
    assert!(
        matches!(
            admit(vec![late]).await,
            Err(Error::DeployRefused(AuthorityRefusal::Expired))
        ),
        "seen only after its session lapsed"
    );
    let early = now.plus(16 * 60 * 1000 - 1);
    let retry = session_version(&fixture, &spec, session(&fixture, early), early);
    let retried = admit(vec![retry, first.clone()]).await;
    assert!(
        retried.is_ok(),
        "never admitted before it lapsed: {retried:?}"
    );
    let again = session_version(&fixture, &spec, session(&fixture, later), later);
    let retried = admit(vec![admitted, again.clone(), first.clone()]).await;
    assert!(retried.is_ok(), "admitted before it lapsed: {retried:?}");

    floor_clock(&fixture, later.plus(16 * 60 * 1000)).await;
    let placed = admit(vec![again, first.clone()]).await;
    assert!(
        placed.is_ok(),
        "the retry's own session lapsed too: {placed:?}"
    );
    assert!(admit(vec![first]).await.is_err());
}

#[tokio::test]
async fn a_swap_onto_a_volume_that_arrived_is_refused_and_leaves_the_baton_as_it_was() {
    use ployz_core::baton::{Held, Kind, MachineIds, Mount, Number, Record, ServiceBirth};
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("swap-arrived");
    std::fs::create_dir_all(&dir.0).unwrap();
    let named = |name: &str| {
        let name = ployz_core::DockerVolumeName::parse(name).unwrap();
        (VolumeOrigin::legacy(&name), name)
    };
    let (kept, logs, imported) = (named("app_data"), named("app_logs"), named("app_imported"));
    let (runtime, _docker) =
        crate::docker::test_support::fake_runtime_with(Default::default()).await;
    let birth = ServiceBirth {
        namespace: app(),
        made_at: ployz_core::authority::Timestamp::from_millis(1).unwrap(),
        nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
    };
    let held = Held::<MachineIds> {
        never_started: false,
        number: Number(4),
        branch: None,
        owner: ployz_core::DeploymentLogId::parse("r1").unwrap(),
        volumes: vec![
            Mount {
                volume: kept.0,
                point: None,
            },
            Mount {
                volume: logs.0,
                point: None,
            },
        ],
        started: Vec::new(),
        skipped: Vec::new(),
        fault: None,
        served: true,
        service: None,
        moved: false,
    };
    runtime
        .lifecycle()
        .keep_baton(&birth, &Record::Held(held.clone()))
        .await
        .unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    plugin.reply(crate::volume_copy::ARRIVED_ROUTE, json!({"Ok": true}));
    plugin.reply(
        crate::volume_copy::SNAPSHOT_TAKE_ROUTE,
        json!({"Ok": {"taken": "77", "newest": "77"}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_containers(Some(runtime.clone()))
        .with_plugin(served);
    let governed = crate::docker::baton_gate::Governed {
        container: ployz_core::ContainerId::parse("c".repeat(64)).unwrap(),
        service: api(),
        kind: Kind::Service,
        volumes: vec![kept.clone(), imported],
        running: false,
        exit: None,
        restart: None,
        may_begin: true,
    };
    let run = ployz_core::DeploymentLogId::parse("r2").unwrap();
    for _ in 0..2 {
        let refused = machine
            .swap_volumes(&runtime, &governed, (&birth, held.clone()), &run)
            .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|error| error.to_string().contains("ployz volume failover")),
            "{refused:?}"
        );
        let batons = runtime.lifecycle().batons().await.unwrap();
        let record =
            crate::docker::baton_gate::naming(&batons, &[kept.0]).map(|kept| kept.record.clone());
        assert_eq!(record, Some(Record::Held(held.clone())));
    }
}

fn restore_birth(name: &str) -> ployz_core::VolumeBirth {
    ployz_core::VolumeBirth {
        namespace: app(),
        name: name.to_owned(),
        made_at: Timestamp::from_millis(1_762_178_640_000).unwrap(),
        nonce: ployz_core::BirthNonce::from_bytes([7; 16]),
        adopts: None,
    }
}

/// A Device's approval to restore entry `id` of `machine`'s Trash into `into`, born as
/// `birth`, signed just now.
fn trash_into_approval(
    fixture: &Fixture,
    machine: ployz_core::MachineId,
    into: &str,
    birth: ployz_core::VolumeBirth,
) -> Signed<ployz_core::authority::TrashIntoApproval> {
    let body =
        ployz_core::authority::TrashIntoApproval::drafted(&ployz_core::authority::TrashIntoTerms {
            cluster: fixture.cluster,
            machine,
            id: ployz_core::TrashId::parse("a".repeat(26)).unwrap(),
            namespace: app(),
            into: ployz_core::DockerVolumeName::parse(into).unwrap(),
            birth,
            issued_at: Timestamp::now(),
            signer: SignerKey::Device(fixture.signer.public().into()),
        });
    Signed::sign(&body, &fixture.signer).unwrap()
}

/// An Operator restores a Trash entry into a new Volume only with a person's approval of
/// that entry, Volume and birth on this Server, and the plugin then makes the root carry the
/// birth's origin.
#[tokio::test]
async fn an_operators_restore_into_a_new_volume_takes_only_an_approval_of_that_volume_here() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("trash-into-approval");
    std::fs::create_dir_all(&dir.0).unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let id = ployz_core::TrashId::parse("a".repeat(26)).unwrap();
    let birth = restore_birth("restore");
    let origin = VolumeOrigin::of(&birth).unwrap();
    plugin.reply(
        crate::volume_copy::TRASH_RESTORE_INTO_ROUTE,
        json!({"Ok": {"id": id, "into": "app_restore", "origin": origin}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_plugin(served)
        .at_operator_scope();
    let here = fixture.machine.record().id();
    let elsewhere = ployz_core::MachineId::parse("5".repeat(32)).unwrap();
    let restore = |approval| ployz_core::RestoreTrashIntoRequest {
        id,
        into: ployz_core::DockerVolumeName::parse("app_restore").unwrap(),
        birth: birth.clone(),
        bound: ployz_core::ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(1 << 30).unwrap(),
        ),
        approval,
    };
    for (approval, field) in [
        (None, None),
        (
            Some(trash_into_approval(
                &fixture,
                elsewhere,
                "app_restore",
                birth.clone(),
            )),
            Some(ployz_core::authority::MismatchField::ThisMachine),
        ),
        (
            Some(trash_into_approval(
                &fixture,
                here,
                "app_other",
                birth.clone(),
            )),
            Some(ployz_core::authority::MismatchField::CopyDestination),
        ),
        (
            Some(trash_into_approval(
                &fixture,
                here,
                "app_restore",
                restore_birth("other"),
            )),
            Some(ployz_core::authority::MismatchField::CopyDestination),
        ),
    ] {
        let refused = machine.restore_trash_into(&restore(approval)).await;
        match field {
            None => assert!(
                matches!(
                    refused,
                    Err(Error::TrashIntoRefused(AuthorityRefusal::Unsigned { .. }))
                ),
                "{refused:?}"
            ),
            Some(field) => assert!(
                matches!(refused, Err(Error::TrashIntoRefused(AuthorityRefusal::Mismatch { field: got })) if got == field),
                "{refused:?}"
            ),
        }
    }
    assert!(plugin.calls.lock().unwrap().is_empty());
    let restored = machine
        .restore_trash_into(&restore(Some(trash_into_approval(
            &fixture,
            here,
            "app_restore",
            birth.clone(),
        ))))
        .await
        .unwrap();
    assert_eq!(restored.origin, origin);
    let calls = plugin.calls.lock().unwrap().clone();
    let [(route, sent)] = &calls[..] else {
        panic!("{calls:?}");
    };
    assert_eq!(route, crate::volume_copy::TRASH_RESTORE_INTO_ROUTE);
    assert_eq!(
        sent,
        &json!({"id": id, "into": "app_restore", "origin": origin, "bound": 1u64 << 30}),
        "the plugin stamps the birth's own origin, never one the caller names"
    );
}

/// A root a restore left hidden that no Create took up is a Volume Docker never heard of,
/// so a delete of it reaches the plugin's own remove and goes back to the Trash.
#[tokio::test]
async fn a_delete_of_a_restored_root_docker_never_registered_moves_it_back_to_the_trash() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("orphan-root");
    std::fs::create_dir_all(&dir.0).unwrap();
    let fake = crate::docker::test_support::FakeDocker::default();
    fake.unknown_volumes
        .lock()
        .unwrap()
        .insert("app_restore".to_owned());
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(fake).await;
    let plugin = crate::storage::test_support::FakePlugin::default();
    let copy = json!({"kind": "root", "readonly": false, "epoch": 1});
    plugin.reply(crate::volume_copy::INSPECT_ROUTE, json!({"Ok": copy}));
    plugin.reply(
        crate::volume_copy::VOLUME_INSPECT_ROUTE,
        json!({"Ok": {"copy": copy}}),
    );
    plugin.reply("VolumeDriver.Remove", json!({"Err": ""}));
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_containers(Some(runtime))
        .with_plugin(served);
    machine
        .remove_volume(
            ployz_core::DockerVolumeName::parse("app_restore").unwrap(),
            false,
        )
        .await
        .unwrap();
    let removes: Vec<Value> = plugin
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(route, _)| route == "VolumeDriver.Remove")
        .map(|(_, sent)| sent.clone())
        .collect();
    assert_eq!(removes, [json!({"Name": "app_restore"})]);
}

/// Docker's not-found for a name the plugin holds no root of stays a not-found: nothing
/// else is removed.
#[tokio::test]
async fn a_delete_of_a_volume_nobody_holds_removes_nothing_through_the_plugin() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("orphan-none");
    std::fs::create_dir_all(&dir.0).unwrap();
    let fake = crate::docker::test_support::FakeDocker::default();
    fake.unknown_volumes
        .lock()
        .unwrap()
        .insert("app_restore".to_owned());
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(fake).await;
    let plugin = crate::storage::test_support::FakePlugin::default();
    plugin.reply(crate::volume_copy::INSPECT_ROUTE, json!({"Ok": null}));
    plugin.reply(crate::volume_copy::VOLUME_INSPECT_ROUTE, json!({"Ok": {}}));
    plugin.reply("VolumeDriver.Remove", json!({"Err": ""}));
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_containers(Some(runtime))
        .with_plugin(served);
    assert!(
        machine
            .remove_volume(
                ployz_core::DockerVolumeName::parse("app_restore").unwrap(),
                false,
            )
            .await
            .is_err()
    );
    assert!(
        plugin
            .routes_called()
            .iter()
            .all(|route| route != "VolumeDriver.Remove")
    );
}
