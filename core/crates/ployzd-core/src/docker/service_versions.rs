//! The `machine.db` tables behind each Service's kept versions and deploy history. Both are
//! keyed by [`ServiceId`], not by a Container, so they outlive the Service's last copy here.

use ployz_core::{
    CreationOutcome, DeployRecord, KEPT_PER_SERVICE, KeptServiceVersion, Namespace,
    ResolvedServiceSpec, ServiceId,
    authority::{
        Approver, CommitSha, PayloadDigest, ServiceVersion, Signed, SourceBuilt, Timestamp,
    },
    image_name::{ImageRef, image_repository},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::spec_store::Error;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kept_versions (
    service_id TEXT NOT NULL,
    digest     TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    kept       TEXT NOT NULL CHECK (json_valid(kept)),
    PRIMARY KEY (service_id, digest)
);
CREATE TABLE IF NOT EXISTS deploy_history (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    service_id TEXT NOT NULL,
    record     TEXT NOT NULL CHECK (json_valid(record))
);
CREATE INDEX IF NOT EXISTS deploy_history_service ON deploy_history (service_id, seq);
";

/// The signed versions that admitted a creation, or the push it runs, which the create keeps
/// with its spec.
#[derive(Clone, Debug)]
pub struct KeptVersion {
    pub digest: PayloadDigest,
    pub signed: Vec<Signed<ServiceVersion>>,
    pub source_built: Option<SourceBuilt>,
    pub commit: Option<CommitSha>,
}

impl KeptVersion {
    /// What a push of `commit` runs. No signature of `digest` stands behind it.
    #[must_use]
    pub const fn pushed(digest: PayloadDigest, commit: CommitSha) -> Self {
        Self {
            digest,
            signed: Vec::new(),
            source_built: None,
            commit: Some(commit),
        }
    }

    /// Of `verified`, the statements an admission verified, the versions of `digest` one
    /// of `signers` signed, the keys whose signatures the Service's floor then admitted,
    /// and the parentless ones they edit: what a creation of the same spec carries on
    /// another Server. Nothing a check refused is kept, so a caller can't fill a Service's
    /// versions with statements that spend a later admission's signature budget.
    #[must_use]
    pub fn of(
        digest: PayloadDigest,
        verified: &[Signed<ServiceVersion>],
        signers: &[Approver],
        source_built: Option<SourceBuilt>,
    ) -> Self {
        let opened: Vec<_> = verified
            .iter()
            .filter_map(|signed| Some((signed, signed.open().ok()?)))
            .filter(|(_, body)| {
                body.digest != digest || signers.iter().any(|by| by.signs_as(body.signer))
            })
            .collect();
        let parents: Vec<PayloadDigest> = opened
            .iter()
            .filter(|(_, body)| body.digest == digest)
            .filter_map(|(_, body)| body.parent)
            .collect();
        let signed = opened
            .into_iter()
            .filter(|(_, body)| {
                body.digest == digest || (body.parent.is_none() && parents.contains(&body.digest))
            })
            .map(|(signed, _)| signed.clone())
            .collect();
        Self {
            digest,
            signed,
            source_built,
            commit: None,
        }
    }
}

/// The tag `image` was pinned from, when it names one beside its digest.
fn source_tag(image: &str) -> Option<String> {
    let reference = ImageRef::new(image);
    reference.digest?;
    (image_repository(reference.name) != reference.name).then(|| reference.name.to_owned())
}

/// Keep `kept` as the newest version of `spec`'s Service. A push takes no signature from the
/// version it runs again, and none of the places signed versions have: a move needs those.
pub(super) fn keep(
    transaction: &Transaction<'_>,
    namespace: &Namespace,
    spec: &ResolvedServiceSpec,
    kept: &KeptVersion,
) -> Result<(), Error> {
    let row = KeptServiceVersion {
        digest: kept.digest,
        namespace: namespace.clone(),
        spec: spec.clone(),
        signed: kept.signed.clone(),
        source_built: kept.source_built.clone(),
        source_tag: source_tag(&spec.container.image),
        commit: kept.commit,
        kept_at: Timestamp::now(),
    };
    let service_id = spec.service_id.as_str();
    let before: Option<KeptServiceVersion> = transaction
        .query_row(
            "SELECT kept FROM kept_versions WHERE service_id = ?1 AND digest = ?2",
            params![service_id, kept.digest.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|before| serde_json::from_str(&before).ok());
    let row = match before {
        Some(before) => KeptServiceVersion {
            commit: row.commit.or(before.commit),
            ..if row.signed.is_empty() { before } else { row }
        },
        None => row,
    };
    transaction.execute(
        "INSERT INTO kept_versions (service_id, digest, seq, kept) \
         VALUES (?1, ?2, (SELECT COALESCE(MAX(seq), 0) + 1 FROM kept_versions), ?3) \
         ON CONFLICT (service_id, digest) DO UPDATE SET seq = excluded.seq, kept = excluded.kept",
        params![
            service_id,
            kept.digest.to_string(),
            serde_json::to_string(&row)?
        ],
    )?;
    transaction.execute(
        "DELETE FROM kept_versions WHERE service_id = ?1 \
         AND (json_array_length(kept, '$.signed') = 0) = ?3 AND seq NOT IN \
         (SELECT seq FROM kept_versions WHERE service_id = ?1 \
          AND (json_array_length(kept, '$.signed') = 0) = ?3 ORDER BY seq DESC LIMIT ?2)",
        params![service_id, KEPT_PER_SERVICE, row.signed.is_empty()],
    )?;
    Ok(())
}

/// Write `kept` over the row of its digest, in its place in the order.
pub(super) fn rewrite(
    transaction: &Transaction<'_>,
    service_id: ServiceId,
    kept: &KeptServiceVersion,
) -> Result<(), Error> {
    transaction.execute(
        "UPDATE kept_versions SET kept = ?3 WHERE service_id = ?1 AND digest = ?2",
        params![
            service_id.as_str(),
            kept.digest.to_string(),
            serde_json::to_string(kept)?
        ],
    )?;
    Ok(())
}

pub(super) fn versions(
    connection: &Connection,
    service_id: ServiceId,
) -> Result<Vec<KeptServiceVersion>, Error> {
    newest(
        connection,
        "SELECT kept FROM kept_versions WHERE service_id = ?1 ORDER BY seq DESC",
        service_id,
    )
}

pub(super) fn record(
    transaction: &Transaction<'_>,
    service_id: ServiceId,
    record: &DeployRecord,
) -> Result<(), Error> {
    let service_id = service_id.as_str();
    transaction.execute(
        "INSERT INTO deploy_history (service_id, record) VALUES (?1, ?2)",
        params![service_id, serde_json::to_string(record)?],
    )?;
    transaction.execute(
        "DELETE FROM deploy_history WHERE service_id = ?1 AND seq NOT IN \
         (SELECT seq FROM deploy_history WHERE service_id = ?1 ORDER BY seq DESC LIMIT ?2)",
        params![service_id, KEPT_PER_SERVICE],
    )?;
    Ok(())
}

pub(super) fn history(
    connection: &Connection,
    service_id: ServiceId,
) -> Result<Vec<DeployRecord>, Error> {
    newest(
        connection,
        "SELECT record FROM deploy_history WHERE service_id = ?1 ORDER BY seq DESC",
        service_id,
    )
}

fn newest<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    query: &str,
    service_id: ServiceId,
) -> Result<Vec<T>, Error> {
    let mut statement = connection.prepare(query)?;
    let rows = statement.query_map([service_id.as_str()], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

/// How the creation `ensured` answers ended, for its history row.
#[must_use]
pub fn outcome_of(ensured: Result<&ployz_core::EnsuredContainer, String>) -> CreationOutcome {
    use ployz_core::{ContainerNow, EnsuredContainer, HealthVerdict};
    match ensured {
        Ok(EnsuredContainer::Ensured { now, health, .. }) => match now {
            ContainerNow::Present(observed) => match health {
                Some(HealthVerdict::Failed { .. }) => CreationOutcome::Unhealthy {
                    container_id: observed.container_id,
                },
                _ => CreationOutcome::Started {
                    container_id: observed.container_id,
                },
            },
            ContainerNow::Absent { .. } => CreationOutcome::Failed {
                message: "the Container is gone".into(),
            },
        },
        Ok(EnsuredContainer::Refused { refusal, .. }) => CreationOutcome::Refused {
            reason: refusal.reason,
        },
        Err(message) => CreationOutcome::Failed { message },
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        ContainerId, ContainerKind, KEPT_PER_SERVICE, Namespace, QualifiedService,
        RecallVersionsRequest, ResolvedServiceSpec, SealingPublicKey, ServiceName,
        authority::{
            Approver, CommitSha, PayloadDigest, ServiceVersion, Signed, Signer, SignerKey,
            Timestamp, VersionId,
        },
    };
    use serde_json::json;

    use super::KeptVersion;
    use crate::docker::spec_store::{CreationSlot, MachineSpecStore};
    use crate::machine::AdmittedBy;

    fn app() -> Namespace {
        Namespace::parse("app").unwrap()
    }

    /// `app/web` running `nginx:1.<minor>-alpine` pinned by digest.
    fn spec(minor: u32) -> ResolvedServiceSpec {
        serde_json::from_value(json!({
            "service_id": "b".repeat(32),
            "name": "web",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": {
                "image": format!("nginx:1.{minor}-alpine@sha256:{}", format!("{minor:02}").repeat(32)),
                "pull_policy": "missing",
            },
        }))
        .unwrap()
    }

    fn kept(spec: &ResolvedServiceSpec) -> KeptVersion {
        let digest = PayloadDigest::of(&spec.to_requested(), &app()).unwrap();
        let signer = Signer::from_seed(&[7; 32]);
        let body = ServiceVersion {
            cluster: SealingPublicKey::from_bytes([1; 32]),
            namespace: app(),
            service: ServiceName::parse("web").unwrap(),
            digest,
            signed_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            forget_older: false,
            parent: None,
            from: None,
        };
        KeptVersion::of(
            digest,
            &[Signed::sign(&body, &signer).unwrap()],
            &[Approver::Signing(signer.public())],
            None,
        )
    }

    /// A statement of the admitted digest that no admitting key signed is never kept, even
    /// one that verified: only an admitting key's signature stood behind the creation.
    #[test]
    fn only_an_admitting_keys_versions_are_kept() {
        let spec = spec(1);
        let admitting = kept(&spec).signed;
        let other = Signer::from_seed(&[8; 32]);
        let body = ServiceVersion {
            signer: SignerKey::Device(other.public().into()),
            ..admitting.first().unwrap().open().unwrap()
        };
        let mut verified = admitting.clone();
        verified.push(Signed::sign(&body, &other).unwrap());
        let signer = Signer::from_seed(&[7; 32]);
        let digest = PayloadDigest::of(&spec.to_requested(), &app()).unwrap();
        let kept = KeptVersion::of(
            digest,
            &verified,
            &[Approver::Signing(signer.public())],
            None,
        );
        assert_eq!(kept.signed, admitting);
    }

    async fn store() -> MachineSpecStore {
        let root = std::env::temp_dir().join(format!(
            "ployzd-kept-versions-{}",
            ployz_core::MachineId::random()
        ));
        MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap()
    }

    async fn create(store: &MachineSpecStore, spec: &ResolvedServiceSpec, copy: u8) -> ContainerId {
        create_kept(store, spec, copy, &kept(spec)).await
    }

    /// A push of commit `minor` that runs `spec(minor)`.
    async fn push(store: &MachineSpecStore, minor: u32) {
        let digest = kept(&spec(minor)).digest;
        let pushed = KeptVersion::pushed(digest, commit(minor));
        create_kept(store, &spec(minor), u8::try_from(minor).unwrap(), &pushed).await;
    }

    fn commit(minor: u32) -> CommitSha {
        CommitSha::parse(&format!("{minor:02}").repeat(20)).unwrap()
    }

    async fn create_kept(
        store: &MachineSpecStore,
        spec: &ResolvedServiceSpec,
        copy: u8,
        kept: &KeptVersion,
    ) -> ContainerId {
        let id = ContainerId::parse(format!("{copy:02x}").repeat(32)).unwrap();
        let slot = CreationSlot::new(&app(), ContainerKind::ServiceContainer, &format!("{copy}"));
        let by = AdmittedBy::Local {
            service: QualifiedService::parse("app/web").unwrap(),
            at: Timestamp::now(),
        };
        store
            .put_created(
                &id,
                &slot,
                spec,
                &by,
                None,
                (
                    &app(),
                    ContainerKind::ServiceContainer,
                    Some(kept),
                    &Default::default(),
                ),
            )
            .await
            .unwrap();
        id
    }

    async fn tags(store: &MachineSpecStore) -> Vec<String> {
        store
            .kept_versions(spec(0).service_id)
            .await
            .unwrap()
            .into_iter()
            .map(|kept| kept.source_tag.unwrap())
            .collect()
    }

    #[tokio::test]
    async fn a_service_keeps_its_newest_ten_versions_and_drops_the_oldest() {
        let store = store().await;
        for minor in 0..=KEPT_PER_SERVICE {
            create(&store, &spec(minor), u8::try_from(minor).unwrap()).await;
        }
        let expected: Vec<String> = (1..=KEPT_PER_SERVICE)
            .rev()
            .map(|minor| format!("nginx:1.{minor}-alpine"))
            .collect();
        assert_eq!(tags(&store).await, expected);
    }

    #[tokio::test]
    async fn a_version_created_again_is_kept_once_as_the_newest() {
        let store = store().await;
        create(&store, &spec(1), 1).await;
        create(&store, &spec(2), 2).await;
        create(&store, &spec(1), 3).await;
        assert_eq!(tags(&store).await, ["nginx:1.1-alpine", "nginx:1.2-alpine"]);
    }

    /// A move to another Server carries the signatures of the version it moves, so pushes,
    /// failing ones included, never take them away.
    #[tokio::test]
    async fn pushes_are_kept_by_commit_and_leave_the_signed_versions_as_they_are() {
        let store = store().await;
        create(&store, &spec(0), 0).await;
        let signed = store.kept_versions(spec(0).service_id).await.unwrap();
        for minor in 1..=KEPT_PER_SERVICE + 1 {
            push(&store, minor).await;
        }
        push(&store, 0).await;
        let kept = store.kept_versions(spec(0).service_id).await.unwrap();
        let commits: Vec<_> = kept.iter().map(|kept| kept.commit.unwrap()).collect();
        let newest: Vec<_> = (2..=KEPT_PER_SERVICE + 1).rev().map(commit).collect();
        assert_eq!(commits, [&[commit(0)], &newest[..]].concat());
        assert_eq!(kept[0].signed, signed[0].signed);
        assert!(kept[1..].iter().all(|kept| kept.signed.is_empty()));

        // A person rolls back to a push.
        create(&store, &spec(5), 50).await;
        let kept = store.kept_versions(spec(0).service_id).await.unwrap();
        assert_eq!(kept[0].commit, Some(commit(5)));
        assert_eq!(kept[0].signed.len(), 1);
    }

    #[tokio::test]
    async fn versions_outlive_the_services_last_copy() {
        let store = store().await;
        let id = create(&store, &spec(1), 1).await;
        assert!(store.remove_keeping(&id, Vec::new()).await.unwrap());
        let kept = store.kept_versions(spec(1).service_id).await.unwrap();
        let [kept] = kept.as_slice() else {
            panic!("one version kept: {kept:?}");
        };
        assert_eq!(kept.spec, spec(1));
        let signed: Vec<_> = kept
            .signed
            .iter()
            .map(|signed| signed.open().unwrap().digest)
            .collect();
        assert_eq!(signed, [kept.digest]);
    }

    /// A version stays replaced across a rename: a newer copy counts under the name asked
    /// about, under the Service ID asked about, or under the ID the version itself ran as.
    #[tokio::test]
    async fn a_newer_copy_replaces_a_version_under_its_name_or_either_id() {
        let service = |minor, name: &str, id: &str| {
            let mut spec = serde_json::to_value(spec(minor)).unwrap();
            spec["name"] = json!(name);
            spec["service_id"] = json!(id.repeat(32));
            serde_json::from_value::<ResolvedServiceSpec>(spec).unwrap()
        };
        let app = app();
        for (newer, asked, replaced) in [
            (("web", "c"), ("web", "d"), true),
            (("api", "c"), ("site", "c"), true),
            (("api", "b"), ("site", "d"), true),
            (("api", "c"), ("web", "b"), false),
        ] {
            let store = store().await;
            let (old, new) = (service(1, "web", "b"), service(2, newer.0, newer.1));
            let version = kept(&old);
            for (id, spec, kept) in [(1, &old, &version), (2, &new, &kept(&new))] {
                let copy = store.test_made(id, (&app, spec), Some(kept)).await;
                store.test_went_in(&copy).await;
            }
            let asked_as = service(1, asked.0, asked.1);
            let request = RecallVersionsRequest {
                namespace: app.clone(),
                service: asked_as.name,
                service_id: asked_as.service_id,
                versions: vec![VersionId::of(version.signed.first().unwrap())],
                rule: None,
            };
            let memories = store.recall_versions(request).await.unwrap();
            let [memory] = memories.as_slice() else {
                panic!("one memory: {memories:?}");
            };
            assert!(memory.last_run.is_some());
            assert_eq!(memory.overtaken.is_some(), replaced, "{newer:?} {asked:?}");
        }
    }

    /// Whatever an earlier release did here, before this one or after a downgrade, the ledger
    /// catches up at the start: a version it kept ran, a copy it left is held and one it
    /// removed is not, and the next copy to go In replaces those with no copy left.
    #[tokio::test]
    async fn the_ledger_catches_up_with_what_an_earlier_release_did() {
        let dir = crate::test_dir::TestDir::new("version-ledger");
        let path = dir.0.join("machine.db");
        let app = app();
        let (gone, running) = (kept(&spec(1)), kept(&spec(2)));
        let as_an_earlier_release = |sql: &str| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch(sql)
                .unwrap();
        };
        let recalled = async |store: &MachineSpecStore| {
            store
                .recall_versions(RecallVersionsRequest {
                    namespace: app.clone(),
                    service: spec(1).name,
                    service_id: spec(1).service_id,
                    versions: [&gone, &running]
                        .iter()
                        .map(|kept| VersionId::of(kept.signed.first().unwrap()))
                        .collect(),
                    rule: None,
                })
                .await
                .unwrap()
        };
        let store = MachineSpecStore::open(path.clone()).await.unwrap();
        let old = store.test_made(1, (&app, &spec(1)), Some(&gone)).await;
        let copy = store.test_made(2, (&app, &spec(2)), Some(&running)).await;
        store.remove(&old).await.unwrap();
        drop(store);

        for forgotten in [
            "DROP TABLE copy_versions; DROP TABLE version_runs;".to_owned(),
            format!("DELETE FROM copy_versions WHERE id = '{copy}'"),
        ] {
            as_an_earlier_release(&forgotten);
            let store = MachineSpecStore::open(path.clone()).await.unwrap();
            let memories = recalled(&store).await;
            let held: Vec<_> = memories.iter().map(|memory| memory.held).collect();
            assert_eq!(held, [false, true]);
            assert!(memories.iter().all(|memory| memory.last_run.is_some()));
            assert!(memories.iter().all(|memory| memory.overtaken.is_none()));
        }

        let store = MachineSpecStore::open(path.clone()).await.unwrap();
        store
            .test_rotated(&copy, &ployz_core::CopyRotation::Out)
            .await;
        let held = recalled(&store).await.iter().any(|memory| memory.held);
        assert!(!held, "a copy that is Out is only waiting to be removed");
        drop(store);

        as_an_earlier_release(&format!("DELETE FROM containers WHERE id = '{copy}'"));
        let store = MachineSpecStore::open(path).await.unwrap();
        let newest = store
            .test_made(3, (&app, &spec(3)), Some(&kept(&spec(3))))
            .await;
        store.test_went_in(&newest).await;
        let replaced: Vec<_> = recalled(&store)
            .await
            .into_iter()
            .map(|memory| {
                use ployz_decide::replaced_version::{Standing, standing};
                let now = Timestamp::now();
                standing((now, now), [memory], true) == Standing::Replaced
            })
            .collect();
        assert_eq!(replaced, [true, true]);
    }
}
