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
    assert!(
        super::refusal_text(&refused)
            .contains(&format!("ployz key scope {code} --add-volume api/data"))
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
    assert!(super::refusal_text(&refused).contains("rotated or removed"));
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
        deploy_lease: None,
        id: ployz_core::TrashId::parse(&id).unwrap(),
        promote: false,
        replace: None,
        approval: None,
    };
    let refused = machine.restore_trash(&request, None).await;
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
        deploy_lease: None,
        id: ployz_core::TrashId::parse(&id).unwrap(),
        promote: false,
        replace: None,
        approval: None,
    };
    let refused = machine.restore_trash(&request, None).await;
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

/// A plain Docker Volume `name` whose data lives under `dir`, made again when it was there.
async fn plain_volume(
    fake: &crate::docker::test_support::FakeDocker,
    machine: &LocalMachine,
    dir: &std::path::Path,
    name: &str,
) -> ployz_core::authority::VolumeCopyRef {
    let data = dir.join(name).join("_data");
    let _absent = std::fs::remove_dir_all(dir.join(name));
    std::fs::create_dir_all(&data).unwrap();
    fake.volumes.lock().unwrap().insert(
        name.to_owned(),
        json!({"Name": name, "Driver": "local", "Mountpoint": data}),
    );
    let name = ployz_core::DockerVolumeName::parse(name).unwrap();
    let found = machine
        .docker()
        .unwrap()
        .volumes()
        .designated(&name)
        .await
        .unwrap();
    let ployz_decide::volume_delete::Designated::Copy(incarnation) = found else {
        panic!("{found:?}");
    };
    ployz_core::authority::VolumeCopyRef { name, incarnation }
}

/// An Operator deletes a Volume that skips the Trash only with a person's approval of that
/// copy: none, one of another Volume, and one sent again once the Volume was made anew all
/// leave it. A Device deletes it unsigned.
#[tokio::test]
async fn an_operators_delete_of_a_volume_with_no_trash_takes_only_an_approval_of_that_copy() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("volume-delete-approval");
    let fake = crate::docker::test_support::FakeDocker::default();
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(fake.clone()).await;
    let device = fixture.machine.clone().with_containers(Some(runtime));
    let operator = device.clone().at_operator_scope();
    let data = plain_volume(&fake, &device, &dir.0, "data").await;
    let other = plain_volume(&fake, &device, &dir.0, "other").await;
    let approve = |copy: &ployz_core::authority::VolumeCopyRef| {
        let body = ployz_core::authority::VolumeDeleteApproval::drafted(
            ployz_core::authority::VolumeDeleteTerms {
                cluster: fixture.cluster,
                machine: device.record().id(),
                volumes: vec![copy.clone()],
                issued_at: Timestamp::now(),
                signer: SignerKey::Device(fixture.signer.public().into()),
            },
        );
        Signed::sign(&body, &fixture.signer).unwrap()
    };
    let held = |name: &str| fake.volumes.lock().unwrap().contains_key(name);

    for approval in [None, Some(approve(&other))] {
        let refused = operator
            .remove_volume(data.name.clone(), false, approval)
            .await;
        assert!(
            matches!(refused, Err(Error::VolumeDeleteRefused(_))),
            "{refused:?}"
        );
    }
    assert!(held("data"));

    let signed = approve(&data);
    operator
        .remove_volume(data.name.clone(), false, Some(signed.clone()))
        .await
        .unwrap();
    assert!(!held("data"));

    let again = plain_volume(&fake, &device, &dir.0, "data").await;
    let replayed = operator
        .remove_volume_exact(
            again.name.clone(),
            again.incarnation.clone(),
            false,
            Some(signed),
        )
        .await;
    assert!(
        matches!(
            replayed,
            Err(Error::VolumeDeleteRefused(AuthorityRefusal::Mismatch {
                field: ployz_core::authority::MismatchField::DeletedVolumes
            }))
        ),
        "{replayed:?}"
    );
    assert!(held("data"));

    device.remove_volume(again.name, false, None).await.unwrap();
    assert!(!held("data"));
}

/// A delete of a Volume the plugin serves always works, and only a person starts its 7 days:
/// an Operator's with no approval, or one of another copy, leaves the data waiting, while an
/// approval of that copy and a Device's own call sign the Trash entry that holds it.
#[tokio::test]
async fn a_managed_volumes_data_waits_unless_a_person_signed_for_that_copy() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("managed-delete-approval");
    std::fs::create_dir_all(&dir.0).unwrap();
    let fake = crate::docker::test_support::FakeDocker::default();
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(fake.clone()).await;
    let plugin = crate::storage::test_support::FakePlugin::default();
    plugin.reply(
        crate::volume_copy::TRASH_SIGN_ROUTE,
        json!({"Ok": "a".repeat(26)}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let device = fixture
        .machine
        .clone()
        .with_containers(Some(runtime))
        .with_plugin(served);
    let operator = device.clone().at_operator_scope();
    let name = ployz_core::DockerVolumeName::parse("managed").unwrap();
    let copy = |guid| ployz_core::VolumeIncarnation::zfs(guid, 0);
    let issued_at = Timestamp::now();
    let approve = |guid| {
        let body = ployz_core::authority::VolumeDeleteApproval::drafted(
            ployz_core::authority::VolumeDeleteTerms {
                cluster: fixture.cluster,
                machine: device.record().id(),
                volumes: vec![ployz_core::authority::VolumeCopyRef {
                    name: name.clone(),
                    incarnation: copy(guid),
                }],
                issued_at,
                signer: SignerKey::Device(fixture.signer.public().into()),
            },
        );
        Some(Signed::sign(&body, &fixture.signer).unwrap())
    };
    for (caller, approval, waits) in [
        (&operator, None, true),
        (&operator, approve(8), true),
        (&operator, approve(7), false),
        (&device, None, false),
    ] {
        for exact in [false, true] {
            fake.volumes.lock().unwrap().insert(
                name.to_string(),
                json!({"Name": name, "Driver": "ployz", "Mountpoint": dir.0.join("managed"),
                    "Status": {"bound_bytes": 1, "used_bytes": 0, "incarnation": copy(7)}}),
            );
            plugin.calls.lock().unwrap().clear();
            let removed = if exact {
                caller
                    .remove_volume_exact(name.clone(), copy(7), false, approval.clone())
                    .await
            } else {
                caller
                    .remove_volume(name.clone(), false, approval.clone())
                    .await
            }
            .unwrap();
            assert_eq!(removed.waits, waits);
            assert!(!fake.volumes.lock().unwrap().contains_key(name.as_str()));
            let signs: Vec<Value> = (plugin.calls.lock().unwrap().iter())
                .filter(|(route, _)| route == crate::volume_copy::TRASH_SIGN_ROUTE)
                .map(|(_, sent)| sent.clone())
                .collect();
            let expected = if waits {
                vec![]
            } else if approval.is_some() {
                vec![json!({"deleted": copy(7), "signed_at": issued_at.as_millis() / 1000})]
            } else {
                vec![json!({"deleted": copy(7)})]
            };
            assert_eq!(signs, expected);
        }
    }

    plugin.reply(crate::volume_copy::TRASH_SIGN_ROUTE, json!({"Ok": null}));
    fake.volumes.lock().unwrap().insert(
        name.to_string(),
        json!({"Name": name, "Driver": "ployz", "Mountpoint": dir.0.join("managed"),
            "Status": {"bound_bytes": 1, "used_bytes": 0, "incarnation": copy(7)}}),
    );
    let unrecorded = device.remove_volume(name, false, None).await.unwrap();
    assert!(
        unrecorded.waits,
        "a signature no entry took leaves it waiting"
    );
}

/// A Kept Volume whose copy can't be read stays and says so, and the approval of the others
/// still admits them. Alone it needs no approval to stay.
#[tokio::test]
async fn a_kept_volume_with_an_unreadable_copy_holds_back_only_itself() {
    use ployz_core::{KeptVolumeRemovalOutcome, RemoveKeptVolumesRequest};
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("kept-volume-unreadable");
    let fake = crate::docker::test_support::FakeDocker::default();
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(fake.clone()).await;
    let device = fixture.machine.clone().with_containers(Some(runtime));
    let operator = device.clone().at_operator_scope();
    let read = plain_volume(&fake, &device, &dir.0, "read").await;
    let unread = plain_volume(&fake, &device, &dir.0, "unread").await.name;
    std::fs::remove_dir_all(dir.0.join("unread")).unwrap();
    let approval = Signed::sign(
        &ployz_core::authority::VolumeDeleteApproval::drafted(
            ployz_core::authority::VolumeDeleteTerms {
                cluster: fixture.cluster,
                machine: device.record().id(),
                volumes: vec![read.clone()],
                issued_at: Timestamp::now(),
                signer: SignerKey::Device(fixture.signer.public().into()),
            },
        ),
        &fixture.signer,
    )
    .unwrap();
    let remove = |volumes: Vec<ployz_core::DockerVolumeName>, approval| {
        operator.remove_kept_volumes(
            RemoveKeptVolumesRequest {
                volumes,
                deploy_lease: None,
                approval,
            },
            None,
        )
    };

    let both = vec![unread.clone(), read.name.clone()];
    let removed = remove(both.clone(), Some(approval)).await.unwrap().results;
    let outcomes: Vec<_> = removed.iter().map(|removal| &removal.outcome).collect();
    assert!(
        matches!(
            outcomes.as_slice(),
            [
                KeptVolumeRemovalOutcome::Failed { .. },
                KeptVolumeRemovalOutcome::NotKept
            ]
        ),
        "{outcomes:?}"
    );

    let refused = remove(both, None).await;
    assert!(
        matches!(refused, Err(Error::VolumeDeleteRefused(_))),
        "{refused:?}"
    );
    let alone = remove(vec![unread], None).await.unwrap().results;
    assert!(
        matches!(
            alone.first().map(|removal| &removal.outcome),
            Some(KeptVolumeRemovalOutcome::Failed { .. })
        ),
        "{alone:?}"
    );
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

/// A version of `spec` as the one step of a bundle the trusted passkey answered, as the
/// dashboard sends it.
fn passkey_version(fixture: &Fixture, spec: &Value) -> Signed<ServiceVersion> {
    use ployz_core::authority::{
        OwnPrompt, ProposalApproval, ProposalRef, ProposalStep, StepDigest, StepKind,
    };
    let operation = ployz_core::OperationId::random();
    let now = Timestamp::now();
    let body = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(spec), &app()).unwrap(),
        signed_at: now,
        signer: SignerKey::Passkey(OwnPrompt::Passkey),
        proposal: Some(ProposalRef {
            operation,
            index: 0,
        }),
        forget_older: false,
        parent: None,
        from: None,
    };
    let bundle = Signed::unsigned(&ProposalApproval {
        cluster: fixture.cluster,
        environment: app(),
        operation,
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Version,
            digest: StepDigest::of(&ployz_core::canonical::to_canonical(&body).unwrap()),
        }],
        issued_at: now,
        expires_at: now.plus(10 * 60 * 1000),
        signer: SignerKey::Passkey(OwnPrompt::Passkey),
    })
    .unwrap();
    let assertion = super::super::rule_grant::tests::answer(&bundle.challenge());
    Signed::proposed(&body, bundle.answered(assertion)).unwrap()
}

/// A version admission queued behind the approval log refuses once the key that signed it is
/// removed before it commits.
async fn queued_admission_refused_after_removal(
    fixture: &Fixture,
    (spec, version): (&Value, Signed<ServiceVersion>),
    removed: ployz_core::authority::KeyRef,
) {
    let operator = fixture.machine.clone().at_operator_scope();
    let wanted = want(spec);
    let pause = super::super::consumption::tests::hold(&fixture.machine.approvals);
    let request = operator.admit_spec(&wanted, None, std::slice::from_ref(&version), Admit::Record);
    tokio::pin!(request);
    assert!(futures_util::poll!(&mut request).is_pending());
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_key(&crate::machine::KeyChangeHeld::for_test(), removed)
                .unwrap()
        })
        .await
        .unwrap();
    drop(pause);
    assert!(request.await.is_err());
}

#[tokio::test]
async fn a_queued_version_cannot_earn_an_admission_after_its_device_is_removed() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let version = version(&fixture, &spec, &fixture.signer, Timestamp::now(), false);
    let key = fixture.signer.public().into();
    queued_admission_refused_after_removal(
        &fixture,
        (&spec, version),
        ployz_core::authority::KeyRef::Signing { key },
    )
    .await;
}

#[tokio::test]
async fn a_queued_version_cannot_earn_an_admission_after_its_passkey_is_removed() {
    let fixture = fixture().await;
    let spec = opening_shared(&fixture);
    let version = passkey_version(&fixture, &spec);
    let key = super::super::rule_grant::tests::passkey()
        .passkey
        .public_key;
    queued_admission_refused_after_removal(
        &fixture,
        (&spec, version),
        ployz_core::authority::KeyRef::Passkey { key },
    )
    .await;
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
        deploy_lease: None,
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
    let copy = json!({"kind": "root", "readonly": false});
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
            None,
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
                None,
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

/// A Trash restore is fenced on the Volume its entry was, which only the Trash names: another
/// Environment's live lease is refused, and so is an Operator's unleased restore while a run
/// holds that Environment. Neither reaches the plugin's restore.
#[tokio::test]
async fn a_trash_restore_is_fenced_on_the_volume_its_entry_was() {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("trash-restore-fence");
    std::fs::create_dir_all(&dir.0).unwrap();
    let plugin = crate::storage::test_support::FakePlugin::default();
    let id = ployz_core::TrashId::parse("c".repeat(26)).unwrap();
    plugin.reply(
        crate::volume_copy::TRASH_LIST_ROUTE,
        json!({"Ok": {"entries": [{"id": id.to_string(), "place": "root",
            "name": "app_data", "trashed_at": 0, "expires_at": 0, "used_bytes": 0}]}}),
    );
    plugin.reply(
        crate::volume_copy::TRASH_RESTORE_ROUTE,
        json!({"Ok": {"id": id.to_string(), "name": "app_data", "place": "root"}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let (runtime, _docker) = crate::docker::test_support::fake_runtime_with(
        crate::docker::test_support::FakeDocker::default(),
    )
    .await;
    let machine = fixture
        .machine
        .clone()
        .with_plugin(served)
        .with_containers(Some(runtime));
    let grant = |environment: &str| {
        let machine = machine.clone();
        let environment = ployz_core::Namespace::parse(environment).unwrap();
        async move {
            let acquired = machine
                .acquire_deploy_lease(ployz_core::AcquireDeployLeaseRequest {
                    environment: environment.clone(),
                    holder_run: ployz_core::DeploymentLogId::parse("deploy-1").unwrap(),
                    resend_key: ployz_core::DeployLeaseResendKey::random(),
                    ttl_seconds: 60,
                })
                .unwrap();
            let ployz_core::DeployLeaseAcquired::Granted { lease_id, .. } = acquired else {
                panic!("a free Environment is granted, got {acquired:?}");
            };
            ployz_core::DeployLease {
                environment,
                lease_id,
            }
        }
    };
    let web = grant("web").await;
    grant("app").await;
    let request = |approval| ployz_core::RestoreTrashRequest {
        deploy_lease: None,
        id,
        promote: false,
        replace: None,
        approval,
    };
    let refused = machine.restore_trash(&request(None), Some(&web)).await;
    assert!(
        matches!(refused, Err(Error::DeployLeaseLost)),
        "{refused:?}"
    );
    let body = ployz_core::authority::TrashApproval::drafted(&ployz_core::authority::TrashTerms {
        cluster: fixture.cluster,
        machine: fixture.machine.record().id(),
        action: ployz_core::authority::TrashAction::Restore,
        ids: vec![id],
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(fixture.signer.public().into()),
    });
    let approval = Signed::sign(&body, &fixture.signer).unwrap();
    let refused = machine
        .clone()
        .at_operator_scope()
        .restore_trash(&request(Some(approval)), None)
        .await;
    assert!(
        matches!(refused, Err(Error::DeployLeaseHeld)),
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

/// What a drain hands another Server for a copy a CI edit admitted: the edit and the
/// version a person signed that it edits, never a version of another spec the Deploy
/// carried beside them, a statement no trusted key signed, or one whose signature
/// names a trusted key but doesn't verify.
#[tokio::test]
async fn a_ci_edits_kept_versions_carry_its_parent_and_admit_the_spec_again_alone() {
    let fixture = fixture().await;
    trust(&fixture, grant(&fixture, None, Vec::new(), 1)).await;
    let spec = opening_shared(&fixture);
    let now = Timestamp::now();
    let root = root(&fixture, &spec, now, false);
    let edit = ServiceVersion {
        cluster: fixture.cluster,
        namespace: app(),
        service: ServiceName::parse("api").unwrap(),
        digest: PayloadDigest::of(&requested(&spec), &app()).unwrap(),
        signed_at: now,
        signer: SignerKey::Device(ci().public().into()),
        proposal: None,
        forget_older: false,
        parent: Some(root.open().unwrap().digest),
        from: Some(ployz_core::authority::Start::of(&requested(&approved(
            &spec,
        )))),
    };
    let edit = Signed::sign(&edit, &ci()).unwrap();
    let other = version(&fixture, &mounting_data(), &fixture.signer, now, false);
    let untrusted = ployz_core::authority::Signer::from_seed(&[9; 32]);
    let forged = version(&fixture, &spec, &untrusted, now, false);
    let mut tampered = serde_json::to_value(&root).unwrap();
    let signature = tampered.pointer_mut("/signatures/0/signature").unwrap();
    let text = signature.as_str().unwrap();
    let flipped = if text.starts_with('0') { "1" } else { "0" };
    *signature = format!("{flipped}{}", text.get(1..).unwrap()).into();
    let tampered: Signed<ServiceVersion> = serde_json::from_value(tampered).unwrap();
    let operator = fixture.machine.clone().at_operator_scope();
    let admitted = operator
        .admit_spec(
            &want(&spec),
            None,
            &[other, forged, tampered, edit.clone(), root.clone()],
            Admit::Check,
        )
        .await
        .unwrap()
        .expect("a creation");
    let kept = admitted
        .kept()
        .expect("versions admitted it")
        .signed
        .clone();
    assert_eq!(kept, [edit, root]);

    let stored: Vec<Signed<ServiceVersion>> =
        serde_json::from_str(&serde_json::to_string(&kept).unwrap()).unwrap();
    let again = operator
        .admit_spec(&want(&spec), None, &stored, Admit::Check)
        .await;
    assert!(matches!(again, Ok(Some(_))), "{again:?}");
}

/// The fixture's Server running copies of `app/api`, whose creations carry `versions`.
struct Running {
    fixture: Fixture,
    operator: LocalMachine,
    _docker: crate::docker::test_support::FakeDocker,
}

impl Running {
    async fn start() -> Self {
        let fixture = fixture().await;
        let (runtime, docker) =
            crate::docker::test_support::fake_runtime_with(Default::default()).await;
        let operator = fixture
            .machine
            .clone()
            .with_containers(Some(runtime))
            .at_operator_scope();
        Self {
            fixture,
            operator,
            _docker: docker,
        }
    }

    /// `minor` of `app/api`, approved on another run than any before it.
    fn approve(&self, minor: u8, ago: u64) -> (Value, Signed<ServiceVersion>) {
        let mut spec = opening_shared(&self.fixture);
        *spec.pointer_mut("/container/image").unwrap() =
            json!(format!("api@sha256:{}", format!("{minor:02}").repeat(32)));
        let at = Timestamp::from_millis(Timestamp::now().as_millis() - ago).unwrap();
        let signed = version(&self.fixture, &spec, &self.fixture.signer, at, false);
        (spec, signed)
    }

    async fn admit(
        &self,
        spec: &Value,
        versions: &[Signed<ServiceVersion>],
    ) -> Result<AdmittedSpec, AuthorityRefusal> {
        let admitted = self
            .operator
            .admit_spec(&want(spec), None, versions, Admit::Record)
            .await;
        match admitted {
            Ok(admitted) => Ok(admitted.expect("a creation")),
            Err(Error::DeployRefused(refusal)) => Err(refusal),
            Err(error) => panic!("{error}"),
        }
    }

    async fn create(&self, id: u8, spec: &Value, kept: Option<&KeptVersion>) -> ContainerId {
        self.specs()
            .test_made(id, (&app(), &resolved(spec, &app())), kept)
            .await
    }

    async fn bring_in(&self, id: &ContainerId) {
        self.specs().test_went_in(id).await;
    }

    fn specs(&self) -> &crate::docker::MachineSpecStore {
        self.operator.docker().unwrap().specs()
    }
}

const REPLACED: AuthorityRefusal = AuthorityRefusal::Mismatch {
    field: MismatchField::Replaced,
};

/// A version makes new copies until a later copy of another one goes In and none of its own
/// is left: beside its replacement, sent again after its own copy failed, and when nobody
/// ran it yet, however long ago it was approved.
#[tokio::test]
async fn a_version_stops_making_copies_once_another_replaced_it() {
    let server = Running::start().await;
    let (old_spec, old) = server.approve(1, 60_000);
    let (new_spec, new) = server.approve(2, 0);
    let (late_spec, late) = server.approve(3, 90_000);
    let old_only = std::slice::from_ref(&old);

    let admitted = server.admit(&old_spec, old_only).await.unwrap();
    let old_copy = server.create(1, &old_spec, admitted.kept()).await;
    server.bring_in(&old_copy).await;

    let admitted = server.admit(&new_spec, std::slice::from_ref(&new)).await;
    let failed = server.create(2, &new_spec, admitted.unwrap().kept()).await;
    server.specs().remove(&failed).await.unwrap();
    server.bring_in(&old_copy).await;

    let admitted = server.admit(&new_spec, std::slice::from_ref(&new)).await;
    let new_copy = server.create(3, &new_spec, admitted.unwrap().kept()).await;
    server.bring_in(&new_copy).await;
    server.admit(&old_spec, old_only).await.unwrap();

    server.specs().remove(&old_copy).await.unwrap();
    let refused = server.admit(&old_spec, old_only).await;
    assert_eq!(refused.unwrap_err(), REPLACED);
    server
        .admit(&new_spec, std::slice::from_ref(&new))
        .await
        .unwrap();
    server
        .admit(&late_spec, std::slice::from_ref(&late))
        .await
        .unwrap();

    let again = version(
        &server.fixture,
        &old_spec,
        &server.fixture.signer,
        Timestamp::now(),
        false,
    );
    let rolled_back = server
        .admit(&old_spec, &[old, again.clone()])
        .await
        .unwrap();
    assert_eq!(rolled_back.kept().unwrap().signed, [again]);
}

/// While a Server doesn't answer, an approval from before the last takeover waits for it, as
/// it may have run and been replaced there, and so do an old one nobody else remembers and
/// one that would make no copy. A new one doesn't, nor one that runs here.
#[tokio::test]
async fn a_silent_server_holds_back_an_old_approval_and_no_new_one() {
    let mut server = Running::start().await;
    let (old_spec, old) = server.approve(1, 60_000);
    let (new_spec, new) = server.approve(2, 30_000);
    let new = std::slice::from_ref(&new);
    let admitted = server.admit(&new_spec, new).await.unwrap();
    let copy = server.create(1, &new_spec, admitted.kept()).await;
    server.bring_in(&copy).await;

    let off: ployz_core::MachineName = "off".parse().unwrap();
    let silent = off.clone();
    let peers: super::super::PeerInventory = Arc::new(move || {
        let silent = vec![silent.clone()];
        Box::pin(async move { Ok((Vec::new(), silent)) })
    });
    server.operator = (server.operator).with_peer_containers_for_test(peers.clone());
    let waits = server
        .operator
        .admit_spec(
            &want(&old_spec),
            None,
            std::slice::from_ref(&old),
            Admit::Record,
        )
        .await;
    assert!(
        matches!(&waits, Err(Error::ApprovalWaits(silent)) if *silent == [off.clone()]),
        "{waits:?}"
    );
    server.admit(&new_spec, new).await.unwrap();

    let mut elsewhere = Running::start().await;
    let (unknown_spec, unknown) = elsewhere.approve(3, 60 * 60_000);
    elsewhere.operator = elsewhere.operator.with_peer_containers_for_test(peers);
    let waits = elsewhere
        .operator
        .admit_spec(&want(&unknown_spec), None, &[unknown], Admit::Record)
        .await;
    assert!(
        matches!(&waits, Err(Error::ApprovalWaits(silent)) if *silent == [off.clone()]),
        "{waits:?}"
    );

    let (_, unknown) = server.approve(4, 30_000);
    let versions = vec![unknown];
    let request = ployz_core::ApplyVersionsRequest { versions };
    let applied = server.operator.apply_versions(request).await;
    assert!(
        matches!(&applied, Err(Error::ServersSilent(silent)) if *silent == [off]),
        "{applied:?}"
    );

    let soon = Timestamp::from_millis(Timestamp::now().as_millis() + 1_000).unwrap();
    let again = version(
        &server.fixture,
        &old_spec,
        &server.fixture.signer,
        soon,
        false,
    );
    let rolled_back = server
        .admit(&old_spec, &[old, again.clone()])
        .await
        .unwrap();
    assert_eq!(rolled_back.kept().unwrap().signed, [again]);
}

/// A version that changes the copies there without making one lasts as long as they do, a
/// failed Deploy of another included, and ends once a newer one replaces them. Applied again
/// after that, it stays ended.
#[tokio::test]
async fn a_version_that_made_no_copy_ends_with_the_copies_it_changed() {
    let server = Running::start().await;
    let (old_spec, old) = server.approve(1, 60_000);
    let (change_spec, change) = server.approve(2, 30_000);
    let (new_spec, new) = server.approve(3, 0);
    let only = std::slice::from_ref(&change);
    let apply = async || {
        let request = ployz_core::ApplyVersionsRequest {
            versions: vec![change.clone()],
        };
        server.operator.apply_versions(request).await.unwrap();
    };

    let admitted = server.admit(&old_spec, &[old]).await.unwrap();
    let old_copy = server.create(1, &old_spec, admitted.kept()).await;
    server.bring_in(&old_copy).await;
    apply().await;

    let admitted = server.admit(&new_spec, &[new]).await.unwrap();
    let failed = server.create(2, &new_spec, admitted.kept()).await;
    server.bring_in(&failed).await;
    server.admit(&change_spec, only).await.unwrap();
    server.specs().remove(&failed).await.unwrap();
    server.bring_in(&old_copy).await;
    server.admit(&change_spec, only).await.unwrap();

    let new_copy = server.create(3, &new_spec, admitted.kept()).await;
    server.bring_in(&new_copy).await;
    server.specs().remove(&old_copy).await.unwrap();
    for _ in 0..2 {
        let refused = server.admit(&change_spec, only).await;
        assert_eq!(refused.unwrap_err(), REPLACED);
        apply().await;
    }
}

/// A drain makes the copy again on another Server from what this one kept, under both the
/// version that made it and the one that changed it. One that would refuse that copy, as a
/// forget that names a parent does, is never kept.
#[tokio::test]
async fn a_version_that_made_no_copy_moves_with_the_copies_it_changed() {
    let server = Running::start().await;
    let (spec, first) = server.approve(1, 60_000);
    let signer = &server.fixture.signer;
    let change = version(&server.fixture, &spec, signer, Timestamp::now(), false);
    let mut refused = first.open().unwrap();
    refused.forget_older = true;
    refused.parent = Some(refused.digest);
    let refused = Signed::sign(&refused, signer).unwrap();

    let admitted = server.admit(&spec, &[first]).await.unwrap();
    let old_copy = server.create(1, &spec, admitted.kept()).await;
    server.bring_in(&old_copy).await;
    for version in [change.clone(), refused] {
        let versions = vec![version];
        let request = ployz_core::ApplyVersionsRequest { versions };
        server.operator.apply_versions(request).await.unwrap();
    }

    let service = resolved(&spec, &app()).service_id;
    let kept = server.specs().kept_versions(service).await.unwrap();
    let admitted = server.admit(&spec, &kept[0].signed).await.unwrap();
    let moved = server.create(2, &spec, admitted.kept()).await;
    server.bring_in(&moved).await;
    server.specs().remove(&old_copy).await.unwrap();
    server.admit(&spec, &[change]).await.unwrap();
}

/// A copy a rule or Full access made carries no version, and replaces the signed one all
/// the same. A CI key still edits the version it replaced.
#[tokio::test]
async fn a_copy_no_version_made_replaces_a_version_but_not_the_edits_of_it() {
    let server = Running::start().await;
    trust(&server.fixture, grant(&server.fixture, None, Vec::new(), 1)).await;
    let spec = opening_shared(&server.fixture);
    let approved_spec = approved(&spec);
    let root = root(&server.fixture, &spec, Timestamp::now(), false);
    let only = std::slice::from_ref(&root);

    let admitted = server.admit(&approved_spec, only).await.unwrap();
    let copy = server.create(1, &approved_spec, admitted.kept()).await;
    server.bring_in(&copy).await;
    let by_rule = server.create(2, &spec, None).await;
    server.bring_in(&by_rule).await;
    server.specs().remove(&copy).await.unwrap();

    let refused = server.admit(&approved_spec, only).await;
    assert_eq!(refused.unwrap_err(), REPLACED);
    let edited = ServiceVersion {
        digest: PayloadDigest::of(&requested(&spec), &app()).unwrap(),
        signer: SignerKey::Device(ci().public().into()),
        parent: Some(root.open().unwrap().digest),
        from: Some(ployz_core::authority::Start::of(&requested(&approved_spec))),
        ..root.open().unwrap()
    };
    let edited = Signed::sign(&edited, &ci()).unwrap();
    server.admit(&spec, &[edited, root]).await.unwrap();
}

/// Catches a registry moved onto Ployz while the Cluster keeps its login, which would then go
/// wherever Ployz Cloud points that domain.
#[tokio::test]
async fn a_deploy_publishing_a_domain_a_login_is_kept_for_waits_for_its_removal() {
    use crate::machine::waypost::setting::Value as Setting;
    use ployz_core::RegistryLoginChange;

    let fixture = fixture().await;
    let write = async |change| {
        let owner = &fixture.machine.owner;
        owner
            .mutate(move |store| store.write_setting(Setting::RegistryLogin(change)))
            .await
            .unwrap()
            .unwrap()
    };
    let deploy = async |hostname: &str| {
        let mut spec = opening_shared(&fixture);
        spec["ports"] = json!([{"mode": "ingress", "hostname": hostname,
            "load_balancer_port": 443, "container_port": 5000, "http_protocol": "https"}]);
        let version = root(&fixture, &spec, Timestamp::now(), false);
        let operator = fixture.machine.clone().at_operator_scope();
        operator
            .admit_spec(&want(&approved(&spec)), None, &[version], Admit::Record)
            .await
            .map(|admitted| admitted.is_some())
    };
    let login = ployz_core::SealedLogin {
        host: "reg.acme.test:5000".to_owned(),
        sealed: ployz_core::Ciphertext::from_bytes(vec![1; 48]),
    };
    assert!(write(RegistryLoginChange::Save(login.clone())).await);
    let refused = deploy("reg.acme.test").await.unwrap_err();
    assert!(
        matches!(&refused, Error::DomainKeepsLogin(host) if *host == login.host),
        "{refused:?}"
    );
    assert!(deploy("web.acme.test").await.unwrap());
    assert!(write(RegistryLoginChange::Remove(login.host)).await);
    assert!(deploy("reg.acme.test").await.unwrap());
}
