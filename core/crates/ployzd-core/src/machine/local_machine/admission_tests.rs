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
async fn only_the_system_namespace_accepts_local_creates_without_a_signature() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let socket = fixture.machine.clone().on_local_socket();
    let operator = fixture.machine.clone().at_operator_scope();
    for caller in [&socket, &operator] {
        for admit in [Admit::Check, Admit::Record] {
            assert!(matches!(
                caller.admit_spec(&wanted, None, &[], admit).await,
                Err(Error::DeployRefused(AuthorityRefusal::NeedsSignature))
            ));
        }
    }

    let device = ployz_core::DeviceKey::from(fixture.signer.public());
    let remote = fixture
        .machine
        .clone()
        .with_management_client(device.into());
    let signed = [version(
        &fixture,
        &spec,
        &fixture.signer,
        Timestamp::now(),
        false,
    )];
    for (caller, versions) in [
        (&socket, signed.as_slice()),
        (&remote, &[]),
        (&operator, signed.as_slice()),
    ] {
        let admitted = caller
            .admit_spec(&wanted, None, versions, Admit::Record)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(admitted.by(), AdmittedBy::Keys { keys, reach: Some(_), .. }
            if matches!(keys.as_slice(), [(KeptKey::Device(key), _)] if *key == fixture.signer.public()))
        );
    }

    let create = |namespace, kind| {
        let mut wanted = want(&spec);
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &mut wanted
        else {
            panic!("expected a create");
        };
        new.slot.namespace = namespace;
        new.slot.kind = kind;
        wanted
    };
    let hook = create(app(), ContainerKind::PreDeployHook);
    assert!(matches!(
        socket.admit_spec(&hook, None, &[], Admit::Record).await,
        Err(Error::DeployRefused(AuthorityRefusal::NeedsSignature))
    ));
    let wanted = create(Namespace::system(), ContainerKind::ServiceContainer);
    let admitted = socket
        .admit_spec(&wanted, None, &[], Admit::Record)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(admitted.by(), AdmittedBy::Local { .. }));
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
            .clone()
            .with_management_client(ployz_core::DeviceKey::from(fixture.signer.public()).into())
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
fn a_legacy_admission_still_reads_but_cannot_create_a_container() {
    let by: AdmittedBy = serde_json::from_value(json!({"by": "free"})).unwrap();
    assert_eq!(by, AdmittedBy::Legacy);
    let spec = resolved(&mounting_data(), &app());
    let mut admitted = AdmittedSpec::test_signed(&app(), &spec);
    assert!(admitted.covers(&app(), &spec));
    admitted.by = by;
    assert!(!admitted.covers(&app(), &spec));
    assert!(
        !AdmittedSpec::own(&app(), &spec)
            .unwrap()
            .covers(&app(), &spec)
    );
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
async fn a_queued_version_cannot_earn_an_admission_after_passkey_removal() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let now = Timestamp::now();
    let version = session_version(&fixture, &spec, session(&fixture, now), now);
    let operator = fixture.machine.clone().at_operator_scope();
    let wanted = want(&spec);
    let pause = super::super::consumption::tests::hold(&fixture.machine.approvals);
    let request = operator.admit_spec(&wanted, None, std::slice::from_ref(&version), Admit::Record);
    tokio::pin!(request);
    assert!(futures_util::poll!(&mut request).is_pending());
    remove_passkey(&fixture).await;
    drop(pause);
    assert!(request.await.is_err());
    assert_eq!(
        admission_receipt(&operator, &version).await.admitted,
        [None]
    );
}

#[tokio::test]
async fn a_session_deploy_is_kept_under_its_passkey_and_outlives_the_window() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let now = Timestamp::now();
    let versions = [session_version(
        &fixture,
        &spec,
        session(&fixture, now),
        now,
    )];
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

async fn admission_receipt(
    operator: &LocalMachine,
    version: &Signed<ServiceVersion>,
) -> ployz_core::VersionsAdmitted {
    let asked = vec![ployz_core::authority::SessionAdmission::of(version).unwrap()];
    operator
        .admitted_versions(ployz_core::AdmittedVersionsRequest { versions: asked })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_live_admission_keeps_a_receipt_and_never_reopens_an_ended_session() {
    let fixture = fixture().await;
    let operator = fixture.machine.clone().at_operator_scope();
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let now = Timestamp::now();
    let grant = session(&fixture, now);
    let versions = [session_version(&fixture, &spec, grant.clone(), now)];
    operator
        .admit_spec(&wanted, None, &versions, Admit::Check)
        .await
        .unwrap()
        .unwrap();
    let [version] = &versions;
    assert_eq!(
        admission_receipt(&operator, version).await.admitted,
        [None],
        "a check earns no receipt"
    );
    let admit = |versions: &[Signed<ServiceVersion>]| {
        let versions = versions.to_vec();
        let operator = operator.clone();
        let wanted = wanted.clone();
        async move {
            operator
                .admit_spec(&wanted, None, &versions, Admit::Record)
                .await
        }
    };
    admit(&versions).await.unwrap().unwrap();

    let answered = admission_receipt(&operator, version).await;
    let [Some(admitted)] = answered.admitted.as_slice() else {
        panic!("{answered:?}");
    };
    let trust = answered.trust.expect("a Member answers with its roster");
    assert_eq!(
        ployz_core::authority::receipt::verify(
            &admitted.receipt,
            ployz_core::authority::Receipted::Admission {
                witness: ployz_core::authority::SessionWitness::of(version).unwrap(),
                version: ployz_core::authority::VersionBodyDigest::of_body(&version.body),
            },
            &trust,
        ),
        Some(admitted.at)
    );
    end(&operator, &grant).await;
    assert!(matches!(
        admit(&versions).await,
        Err(Error::DeployRefused(AuthorityRefusal::SessionEnded))
    ));
    let mut carried = version.clone();
    carried.admission = Some(Box::new(admitted.receipt));
    assert!(
        admit(std::slice::from_ref(&carried))
            .await
            .unwrap()
            .is_some(),
        "an End keeps what was admitted before it"
    );
}

#[tokio::test]
async fn a_session_version_stands_after_its_session_only_by_its_own_trusted_receipt() {
    let fixture = fixture().await;
    let operator = fixture.machine.clone().at_operator_scope();
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let now = Timestamp::now();
    let grant = session(&fixture, now);
    let version = session_version(&fixture, &spec, grant.clone(), now);
    let sibling = session_version(&fixture, &spec, grant, now.plus(1));
    let admit = |version: Signed<ServiceVersion>| {
        let operator = operator.clone();
        let wanted = wanted.clone();
        async move {
            operator
                .admit_spec(&wanted, None, &[version], Admit::Record)
                .await
                .map(|admitted| admitted.is_some())
        }
    };
    assert!(admit(version.clone()).await.unwrap());
    let [Some(admitted)] = admission_receipt(&operator, &version).await.admitted[..] else {
        panic!("no receipt");
    };

    floor_clock(&fixture, now.plus(16 * 60 * 1000)).await;
    let expired = |result: Result<bool, Error>| {
        matches!(result, Err(Error::DeployRefused(AuthorityRefusal::Expired)))
    };
    assert!(expired(admit(version.clone()).await), "omitted");
    let mut carried = version.clone();
    carried.admission = Some(Box::new(admitted.receipt));
    assert!(admit(carried.clone()).await.unwrap(), "its own receipt");
    assert_eq!(
        admission_receipt(&operator, &version).await.admitted,
        [Some(admitted)],
        "a replay leaves the first receipt as it was"
    );
    let mut swapped = version.clone();
    swapped.witness = Some(Box::new(admitted.receipt));
    assert!(expired(admit(swapped).await), "under the witness purpose");
    let mut borrowed = sibling.clone();
    borrowed.admission = Some(Box::new(admitted.receipt));
    assert!(expired(admit(borrowed).await), "on a sibling version");
    let mut altered = version.clone();
    let mut bytes = *admitted.receipt.as_bytes();
    bytes[40] ^= 1;
    altered.admission = Some(Box::new(ployz_core::authority::ReceiptProof::from_bytes(
        bytes,
    )));
    assert!(expired(admit(altered).await), "altered");

    let stranger = ployz_core::authority::Signer::from_seed(&[77; 32]);
    let record = fixture.machine.record();
    let mut member = crate::machine::waypost::owner(&record).unwrap();
    member.waypost_key = ployz_core::WaypostPublicKey(*stranger.public().as_bytes());
    let installation = ployz_core::authority::Installation {
        root: record.roster_root().unwrap(),
        network: record.roster_network().unwrap(),
        cluster: fixture.cluster,
    };
    let mut forged = version.clone();
    forged.admission = ployz_core::authority::receipt::issue(
        ployz_core::authority::Receipted::Admission {
            witness: ployz_core::authority::SessionWitness::of(&version).unwrap(),
            version: ployz_core::authority::VersionBodyDigest::of_body(&version.body),
        },
        installation,
        &member,
        &stranger,
        admitted.at,
    )
    .map(Box::new);
    assert!(forged.admission.is_some());
    assert!(
        expired(admit(forged).await),
        "a key outside this Server's roster, such as a removed issuer's, proves nothing"
    );
}

fn session_rule(fixture: &Fixture, issued_at: Timestamp) -> ployz_core::SessionSigned {
    let mut rule = super::super::rule_grant::tests::rule_for(
        fixture.cluster,
        fixture.machine.record().id(),
        &fixture.signer,
        &fixture.record,
    );
    rule.signer = SignerKey::Session(ployz_core::authority::OwnSession::Session);
    rule.issued_at = issued_at;
    ployz_core::SessionSigned::Rule(
        Signed::in_session(&rule, &browser(), session(fixture, issued_at)).unwrap(),
    )
}

#[tokio::test]
async fn a_queued_witness_requires_the_passkey_to_still_be_trusted() {
    let fixture = fixture().await;
    let pause = super::super::consumption::tests::hold(&fixture.machine.approvals);
    let signed = session_rule(&fixture, Timestamp::now());
    let request = fixture
        .machine
        .witness_session(ployz_core::WitnessSessionRequest { signed });
    tokio::pin!(request);
    assert!(futures_util::poll!(&mut request).is_pending());
    remove_passkey(&fixture).await;
    drop(pause);
    assert!(matches!(request.await, Err(Error::WitnessRefused(_))));
}

#[tokio::test]
async fn a_live_rule_gets_a_witness_and_a_resend_after_the_session_gets_the_same_one() {
    let fixture = fixture().await;
    let signed = |at| session_rule(&fixture, at);
    let witness = |signed| {
        fixture
            .machine
            .witness_session(ployz_core::WitnessSessionRequest { signed })
    };
    let now = Timestamp::now();
    let first = witness(signed(now)).await.unwrap();
    floor_clock(&fixture, now.plus(16 * 60 * 1000)).await;
    assert_eq!(
        witness(signed(now)).await.unwrap(),
        first,
        "a lost reply gets the kept receipt, with no new time"
    );
    assert!(matches!(
        witness(signed(now.plus(1))).await,
        Err(Error::WitnessRefused(AuthorityRefusal::Expired))
    ));
}

#[tokio::test]
async fn a_deploy_signed_again_after_a_session_lapsed_admits_only_the_live_signature() {
    let fixture = fixture().await;
    let operator = fixture.machine.clone().at_operator_scope();
    let spec = opening_shared(&fixture);
    let wanted = want(&spec);
    let now = Timestamp::now();
    let later = now.plus(16 * 60 * 1000);
    let versions = [
        session_version(&fixture, &spec, session(&fixture, now), now),
        session_version(&fixture, &spec, session(&fixture, later), later),
    ];
    let admit = || operator.admit_spec(&wanted, None, &versions, Admit::Record);
    floor_clock(&fixture, later).await;
    let admitted = admit().await.unwrap().unwrap();
    assert!(matches!(admitted.by(), AdmittedBy::Keys { keys, .. }
        if matches!(keys.as_slice(), [(KeptKey::Passkey(_), at)] if *at == later)));
    floor_clock(&fixture, later.plus(16 * 60 * 1000)).await;
    assert!(matches!(
        admit().await,
        Err(Error::DeployRefused(AuthorityRefusal::Expired))
    ));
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
            matches!(
                &refused,
                Err(Error::Docker(crate::docker::Error::BatonRefused(_)))
            ),
            "{refused:?}"
        );
        let batons = runtime.lifecycle().batons().await.unwrap();
        let record =
            crate::docker::baton_gate::naming(&batons, &[kept.0]).map(|kept| kept.record.clone());
        assert_eq!(record, Some(Record::Held(held.clone())));
    }
}

fn restore_birth(name: &str, on: ployz_core::MachineId) -> ployz_core::VolumeBirth {
    ployz_core::VolumeBirth {
        namespace: app(),
        name: name.to_owned(),
        made_at: Timestamp::from_millis(1_762_178_640_000).unwrap(),
        nonce: ployz_core::BirthNonce::from_bytes([7; 16]),
        adopts: None,
        first_on: Some(on),
        restored: true,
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
    let here = fixture.machine.record().id();
    let birth = restore_birth("restore", here);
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
                restore_birth("other", here),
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
