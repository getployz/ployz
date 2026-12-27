//! The `machine.db` tables behind [`ployz_decide::replaced_version`]: which signed versions
//! and rule builds made or changed each copy here, when each last ran, and which copies went
//! In. The runs outlive their copies and are never pruned: one short row per approval that ran.

use ployz_core::{
    ContainerKind, CopyRotation, KeptServiceVersion, Namespace, QualifiedService,
    RecallVersionsRequest, ResolvedServiceSpec, ServiceId, ServingCopy, VersionMemory,
    authority::{
        PayloadDigest, ServiceVersion, Signed, Timestamp, VersionId, deploy::content_addressed,
    },
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::spec_store::{Error, slotted};

/// A rule's copy runs under the ID of its build. A `version` of `''` is every copy with
/// neither.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS copy_versions (
    id         TEXT NOT NULL PRIMARY KEY,
    namespace  TEXT NOT NULL,
    name       TEXT NOT NULL,
    service_id TEXT NOT NULL,
    versions   TEXT NOT NULL CHECK (json_valid(versions)),
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS version_runs (
    namespace     TEXT NOT NULL,
    name          TEXT NOT NULL,
    version       TEXT NOT NULL,
    service_id    TEXT NOT NULL,
    last_run      INTEGER NOT NULL,
    in_created_at INTEGER,
    PRIMARY KEY (namespace, name, version)
);
CREATE INDEX IF NOT EXISTS version_runs_version ON version_runs (version);
CREATE INDEX IF NOT EXISTS version_runs_name_in ON version_runs (namespace, name, in_created_at);
CREATE INDEX IF NOT EXISTS version_runs_service_in ON version_runs (namespace, service_id, in_created_at);
";

/// The versions among `signed` that sign `digest`, leaving out the parents they edit.
pub(super) fn signing(digest: PayloadDigest, signed: &[Signed<ServiceVersion>]) -> Vec<VersionId> {
    signed
        .iter()
        .filter(|version| version.open().is_ok_and(|body| body.digest == digest))
        .map(VersionId::of)
        .collect()
}

fn millis(at: Timestamp) -> i64 {
    i64::try_from(at.as_millis()).unwrap_or(i64::MAX)
}

fn timestamp(millis: Option<i64>) -> Option<Timestamp> {
    Timestamp::from_millis(u64::try_from(millis?).ok()?).ok()
}

/// Record the copy `id` of `spec`'s Service, made at `at` under `versions`. One that repeats
/// what already serves runs from `at`, and takes over from nothing newer than that did.
pub(super) fn made(
    transaction: &Transaction<'_>,
    id: &str,
    (namespace, spec): (&Namespace, &ResolvedServiceSpec),
    versions: &[VersionId],
    (at, since): (Timestamp, Option<Timestamp>),
) -> Result<(), Error> {
    let (namespace, name) = (namespace.as_str(), spec.name.as_str());
    let service_id = spec.service_id.as_str();
    transaction.execute(
        "INSERT OR REPLACE INTO copy_versions (id, namespace, name, service_id, versions, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, namespace, name, service_id, serde_json::to_string(versions)?, millis(since.unwrap_or(at))],
    )?;
    for version in versions {
        ran(
            transaction,
            (namespace, name, service_id),
            &version.to_string(),
            at,
        )?;
    }
    Ok(())
}

fn ran(
    transaction: &Transaction<'_>,
    (namespace, name, service_id): (&str, &str, &str),
    version: &str,
    at: Timestamp,
) -> Result<(), Error> {
    transaction.execute(
        "INSERT INTO version_runs (namespace, name, version, service_id, last_run) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (namespace, name, version) DO UPDATE SET \
         service_id = excluded.service_id, last_run = MAX(last_run, excluded.last_run)",
        params![namespace, name, version, service_id, millis(at)],
    )?;
    Ok(())
}

/// Record that the copy `id` went In at `at`. A copy that comes back In counts as a later
/// run of its own version, and never as a later copy than the one it takes over from.
pub(super) fn went_in(transaction: &Transaction<'_>, id: &str, at: Timestamp) -> Result<(), Error> {
    let copy = transaction
        .query_row(
            "SELECT namespace, name, service_id, versions, created_at FROM copy_versions WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((namespace, name, service_id, versions, created_at)) = copy else {
        return Ok(());
    };
    let mut versions: Vec<String> = serde_json::from_str(&versions)?;
    if versions.is_empty() {
        versions.push(String::new());
    }
    for version in &versions {
        ran(transaction, (&namespace, &name, &service_id), version, at)?;
        transaction.execute(
            "UPDATE version_runs SET in_created_at = MAX(COALESCE(in_created_at, 0), ?4) \
             WHERE namespace = ?1 AND name = ?2 AND version = ?3",
            params![namespace, name, version, created_at],
        )?;
    }
    Ok(())
}

/// The ID of the Service whose copies are In here under `service`'s name.
pub(super) fn serving(
    connection: &Connection,
    service: &QualifiedService,
) -> Result<Option<ServiceId>, Error> {
    let id: Option<String> = connection
        .query_row(
            "SELECT service_id FROM copy_versions JOIN rotations USING (id) \
             WHERE namespace = ?1 AND name = ?2 AND rotation = ?3 LIMIT 1",
            params![
                service.namespace.as_str(),
                service.name.as_str(),
                serde_json::to_string(&CopyRotation::In)?
            ],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id.and_then(|id| ServiceId::parse(id).ok()))
}

/// What `spec` runs in `namespace`, when it says exactly that: a tag can come to name
/// another image.
pub(crate) fn runs(namespace: &Namespace, spec: &ResolvedServiceSpec) -> Option<PayloadDigest> {
    content_addressed(&spec.container.image)
        .then(|| PayloadDigest::of(&spec.to_requested(), namespace).ok())
        .flatten()
}

/// Each copy of the Service `request` names that is In or Held here.
pub(super) fn serving_copies(
    connection: &Connection,
    request: &RecallVersionsRequest,
) -> Result<Vec<ServingCopy>, Error> {
    let mut statement = connection.prepare(
        "SELECT rotations.rotation, creations.slot, containers.service_spec, \
         copy_versions.versions, copy_versions.created_at \
         FROM containers JOIN rotations USING (id) JOIN creations USING (id) \
         LEFT JOIN copy_versions USING (id)",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<i64>>(4)?,
        ))
    })?;
    let mut serving = Vec::new();
    for row in rows {
        let (rotation, slot, spec, versions, created_at) = row?;
        let Ok((namespace, ContainerKind::ServiceContainer, _)) =
            serde_json::from_str::<(Namespace, ContainerKind, String)>(&slot)
        else {
            continue;
        };
        if namespace != request.namespace || !slotted(&serde_json::from_str(&rotation)?) {
            continue;
        }
        let Ok(spec) = serde_json::from_str::<ResolvedServiceSpec>(&spec) else {
            continue;
        };
        if spec.name != request.service && spec.service_id != request.service_id {
            continue;
        }
        let since = timestamp(created_at);
        serving.push(ServingCopy {
            digest: since.and_then(|_| runs(&namespace, &spec)),
            since: since.unwrap_or_else(Timestamp::now),
            versions: match versions {
                Some(versions) => serde_json::from_str(&versions)?,
                None => Vec::new(),
            },
        });
    }
    Ok(serving)
}

/// Record that `version` changes the copies of `service` In here at `at` without making
/// one: it runs in each from now on, beside the version that made it. False when it ran
/// here before, which changes nothing, or no copy is In here.
pub(super) fn applied(
    transaction: &Transaction<'_>,
    (service, service_id): (&QualifiedService, ServiceId),
    version: &VersionId,
    at: Timestamp,
) -> Result<bool, Error> {
    let (namespace, name) = (service.namespace.as_str(), service.name.as_str());
    let version = version.to_string();
    let ran_before: bool = transaction.query_row(
        "SELECT EXISTS (SELECT 1 FROM version_runs WHERE version = ?1)",
        [&version],
        |row| row.get(0),
    )?;
    if ran_before {
        return Ok(false);
    }
    let copies = transaction.execute(
        "UPDATE copy_versions SET versions = json_insert(versions, '$[#]', ?1) \
         WHERE namespace = ?2 AND name = ?3 \
         AND id IN (SELECT id FROM rotations WHERE rotation = ?4)",
        params![
            version,
            namespace,
            name,
            serde_json::to_string(&CopyRotation::In)?
        ],
    )?;
    if copies > 0 {
        ran(
            transaction,
            (namespace, name, service_id.as_str()),
            &version,
            at,
        )?;
    }
    Ok(copies > 0)
}

/// What this Machine remembers of each version `request` names, in its order. The Service's
/// other versions count under its name or its ID, so a rename keeps them. A copy that is Out
/// holds no version: only its removal follows, however long a silent Server delays that. Each
/// newest copy is one seek, as an `OR` over the name and the IDs reads every run in the
/// Namespace.
pub(super) fn recall(
    connection: &Connection,
    request: &RecallVersionsRequest,
) -> Result<Vec<VersionMemory>, Error> {
    let mut memory = connection.prepare(
        "SELECT (SELECT MAX(last_run) FROM version_runs WHERE version = ?1), \
         EXISTS (SELECT 1 FROM copy_versions, json_each(copy_versions.versions) AS made WHERE made.value = ?1 \
          AND copy_versions.id NOT IN (SELECT id FROM rotations WHERE rotation = '\"out\"')), \
         (SELECT MAX(newest) FROM \
          (SELECT MAX(in_created_at) AS newest FROM version_runs \
           WHERE version != ?1 AND namespace = ?2 AND name = ?3 \
           UNION ALL \
           SELECT (SELECT MAX(in_created_at) FROM version_runs \
                   WHERE version != ?1 AND namespace = ?2 AND service_id = service.id) \
           FROM (SELECT ?4 AS id UNION SELECT service_id FROM version_runs WHERE version = ?1) \
           AS service))",
    )?;
    let memories = request.versions.iter().map(|version| {
        memory.query_row(
            params![
                version.to_string(),
                request.namespace.as_str(),
                request.service.as_str(),
                request.service_id.as_str()
            ],
            |row| {
                Ok(VersionMemory {
                    last_run: timestamp(row.get(0)?),
                    held: row.get(1)?,
                    overtaken: timestamp(row.get(2)?),
                })
            },
        )
    });
    Ok(memories.collect::<Result<_, _>>()?)
}

/// Bring the ledger up to what an earlier release did here since this one last ran: the
/// versions it kept ran, its copies are held, and the copies it removed are not. When its
/// copies went In is unknown, so the next one to go In replaces those versions. A row this
/// release can't read is left out.
pub(super) fn catch_up(connection: &mut Connection) -> Result<(), Error> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute(
        "DELETE FROM copy_versions WHERE id NOT IN (SELECT id FROM containers)",
        [],
    )?;
    let kept: Vec<KeptServiceVersion> = transaction
        .prepare("SELECT kept FROM kept_versions")?
        .query_map([], |row| row.get::<_, String>(0))?
        .filter_map(|row| serde_json::from_str(&row.ok()?).ok())
        .filter(|kept: &KeptServiceVersion| !kept.signed.is_empty())
        .collect();
    for kept in &kept {
        let service = (
            kept.namespace.as_str(),
            kept.spec.name.as_str(),
            kept.spec.service_id.as_str(),
        );
        for version in signing(kept.digest, &kept.signed) {
            ran(&transaction, service, &version.to_string(), kept.kept_at)?;
        }
    }
    let copies: Vec<(String, Namespace, ResolvedServiceSpec)> = transaction
        .prepare(
            "SELECT containers.id, creations.slot, containers.service_spec FROM containers \
             JOIN creations ON creations.id = containers.id \
             WHERE containers.id NOT IN (SELECT id FROM copy_versions)",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .filter_map(|row| {
            let (id, slot, spec) = row.ok()?;
            let (namespace, kind, _): (Namespace, ContainerKind, String) =
                serde_json::from_str(&slot).ok()?;
            (kind == ContainerKind::ServiceContainer).then_some((
                id,
                namespace,
                serde_json::from_str(&spec).ok()?,
            ))
        })
        .collect();
    let signs = |spec: &ResolvedServiceSpec, namespace: &Namespace| {
        PayloadDigest::of(&spec.to_requested(), namespace).ok()
    };
    for (id, namespace, spec) in &copies {
        let digest = signs(spec, namespace);
        let Some(kept) = kept.iter().find(|kept| {
            kept.spec.service_id == spec.service_id
                && kept.namespace == *namespace
                && digest.is_some()
                && signs(&kept.spec, namespace) == digest
        }) else {
            continue;
        };
        let versions = signing(kept.digest, &kept.signed);
        made(
            &transaction,
            id,
            (namespace, spec),
            &versions,
            (kept.kept_at, None),
        )?;
    }
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
impl super::spec_store::MachineSpecStore {
    /// Record copy `id` of `spec` as its admission and create do, a millisecond after
    /// anything before it.
    pub(crate) async fn test_made(
        &self,
        id: u8,
        (namespace, spec): (&Namespace, &ResolvedServiceSpec),
        kept: Option<&super::KeptVersion>,
    ) -> ployz_core::ContainerId {
        let by = crate::machine::AdmittedBy::Local {
            service: ployz_core::QualifiedService::new(namespace.clone(), spec.name.clone()),
            at: Timestamp::now(),
        };
        self.test_made_by(id, (namespace, spec), kept, &by).await
    }

    pub(crate) async fn test_made_by(
        &self,
        id: u8,
        (namespace, spec): (&Namespace, &ResolvedServiceSpec),
        kept: Option<&super::KeptVersion>,
        by: &crate::machine::AdmittedBy,
    ) -> ployz_core::ContainerId {
        let before = Timestamp::now();
        while Timestamp::now() == before {
            std::hint::spin_loop();
        }
        let id = ployz_core::ContainerId::parse(format!("{id:02x}").repeat(32)).unwrap();
        let kind = ContainerKind::ServiceContainer;
        let slot = super::spec_store::CreationSlot::new(namespace, kind, id.as_str());
        let service = RecallVersionsRequest {
            namespace: namespace.clone(),
            service: spec.name.clone(),
            service_id: spec.service_id,
            versions: Vec::new(),
            rule: None,
        };
        let serving = self.serving_copies(service).await.unwrap();
        let repeated = runs(namespace, spec)
            .map(|digest| ployz_decide::replaced_version::repeats(digest, &serving))
            .unwrap_or_default();
        self.put_created(
            &id,
            &slot,
            spec,
            by,
            None,
            (namespace, kind, kept, &repeated),
        )
        .await
        .unwrap();
        id
    }

    /// Write copy `id` In as its rotation turn does.
    pub(crate) async fn test_went_in(&self, id: &ployz_core::ContainerId) {
        self.test_rotated(id, &ployz_core::CopyRotation::In).await;
    }

    /// Write copy `id`'s rotation as its turn does.
    pub(crate) async fn test_rotated(
        &self,
        id: &ployz_core::ContainerId,
        to: &ployz_core::CopyRotation,
    ) {
        let read = self.rotation(id).await.unwrap();
        let written = self
            .set_rotation_from(id, read.as_ref(), to, None)
            .await
            .unwrap();
        assert!(written);
    }
}
