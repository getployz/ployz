//! The signatures a Deploy or a drain hands every Server with a Container change.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use crate::cluster::{Call, Carried, Client};
use futures_util::{StreamExt as _, stream};
use ployz_core::{
    AnswerWhen, ContainerKind, ContainerLocator, ContainerWant, CreationKey, DeployLease,
    FORBIDDEN_CODE, Gen, KeptServiceVersion, ListServiceVersionsRequest, MachineId, MachineTarget,
    Namespace, NewContainer, ResolvedServiceSpec, RpcError, RpcErrorCode, RunRotation, RunTarget,
    SIGNED_VERSION_CAPABILITY, ServiceName, SlotKey,
    authority::{
        BuiltImageDigest, CommitAuthority, KeptRule, PayloadDigest, RuleEvidence, ServiceVersion,
        Signed, SourceBuilt, VerifiedBuild,
        version::{MAX_CHECKED, MAX_PRESENTED},
    },
    op,
};

/// How many Servers are asked for their kept versions at once.
const READ_AT_ONCE: usize = 8;

/// The signatures a client hands each Server with a Container change.
#[derive(Clone, Debug, Default)]
pub struct Approvals {
    /// A rule's proof for each Service it built, when a rule deploys in place of a
    /// person's signature.
    proofs: RuleProofs,
    versions: Versions,
    built: BTreeMap<ServiceName, SourceBuilt>,
    leases: Leased,
}

/// The Deploy leases a run carries, one on every change it sends to that Machine.
#[derive(Clone, Debug, Default)]
enum Leased {
    /// A run that takes no leases, as a drain does.
    #[default]
    None,
    /// A run that leased these Machines sends nothing to any other, as the lease model's
    /// driver does: a Machine it skipped may since have granted another run.
    Held(BTreeMap<MachineId, DeployLease>),
}

/// A signed version a Deploy hands its Servers, by the digest it signs and the one it
/// names as its parent.
#[derive(Clone, Debug)]
struct Kept {
    digest: PayloadDigest,
    parent: Option<PayloadDigest>,
    version: Signed<ServiceVersion>,
}

/// Where a new creation's signed versions come from.
#[derive(Clone, Debug, Default)]
enum Versions {
    #[default]
    None,
    /// A Deploy's: the versions of each Service it creates, by the digest each signs. A
    /// copy carries those of its own spec's digest and the parentless ones they edit.
    ByService(BTreeMap<ServiceName, Vec<Kept>>),
    /// A drain's: each moved copy runs its own spec, so its versions are read from the
    /// Servers when the drain reaches it.
    Kept(KeptVersions),
}

/// The signed versions the Servers keep of what they ran. A Server can withhold a version
/// but not forge one: each Server a copy moves to checks every signature against the keys
/// it trusts.
#[derive(Clone)]
pub struct KeptVersions {
    client: Client,
    /// The Servers asked, in order, until one keeps a version of the spec.
    servers: Vec<MachineId>,
}

impl std::fmt::Debug for KeptVersions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KeptVersions")
            .field("servers", &self.servers)
            .finish_non_exhaustive()
    }
}

impl KeptVersions {
    #[must_use]
    pub fn new(client: Client, servers: Vec<MachineId>) -> Self {
        Self { client, servers }
    }

    /// What the Servers keep of exactly `spec` in `namespace`: every Server that answers is
    /// asked, and the signatures of each row it keeps for the spec are joined, the newest
    /// row's first, so a row one Server kept under a key since removed doesn't hide another
    /// Server's. Rows kept at the same time stay in the Servers' order. A Server that can't
    /// be read, or doesn't answer in time, is passed over. `None` when none keeps a
    /// signature.
    pub async fn of(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
    ) -> Option<KeptServiceVersion> {
        let mut reads = stream::iter(self.servers.clone())
            .map(|server| {
                let mut client = self.client.clone();
                async move {
                    let request = ListServiceVersionsRequest {
                        service_id: spec.service_id,
                    };
                    let target = MachineTarget::from(&server);
                    let read = client
                        .call::<op::ListServiceVersions>(request, Call::target_read(&target))
                        .await;
                    (server, read)
                }
            })
            .buffered(READ_AT_ONCE);
        let mut rows = Vec::new();
        while let Some((server, read)) = reads.next().await {
            match read {
                Ok(kept) => rows.extend(
                    kept.versions
                        .into_iter()
                        .filter(|kept| keeps(kept, namespace, spec)),
                ),
                Err(error) => {
                    tracing::warn!(%error, %server, service = %spec.name, "could not read a Server's kept versions");
                }
            }
        }
        join(rows)
    }

    /// Whether `probe` admits another copy of `spec` now, under what [`Self::of`] finds: a
    /// Server checks the kept signatures against the keys it trusts and the Service's floor,
    /// or that an automatic deploy rule runs the same version, as a move's target will, and
    /// creates nothing. Only that refusal counts against kept signatures; a probe that can't
    /// be read, or that can't check, leaves the move to find out.
    pub async fn admitted(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        probe: Option<&MachineId>,
    ) -> bool {
        let kept = self.of(namespace, spec).await;
        let signed = kept.is_some();
        let Some(probe) = probe else {
            return signed;
        };
        let (versions, source_built) =
            kept.map_or_else(Default::default, |kept| (kept.signed, kept.source_built));
        let carried = Carried {
            rule: None,
            versions,
            source_built,
            deploy_lease: None,
        };
        let checked = self
            .client
            .check_container(
                probe,
                probe_want(namespace, spec),
                async |_: &ContainerWant| carried,
            )
            .await;
        match checked {
            Ok(()) => true,
            Err(error)
                if error.code == RpcErrorCode::from(FORBIDDEN_CODE)
                    && error
                        .details
                        .get("capability")
                        .and_then(|named| named.as_str())
                        == Some(SIGNED_VERSION_CAPABILITY) =>
            {
                false
            }
            Err(_) => signed,
        }
    }

    async fn carried(
        &self,
        new: &NewContainer,
    ) -> (Vec<Signed<ServiceVersion>>, Option<SourceBuilt>) {
        match self.of(&new.slot.namespace, &new.resolved_spec).await {
            Some(kept) => (kept.signed, kept.source_built),
            None => (Vec::new(), None),
        }
    }
}

/// The rows kept of one spec as one: the newest row with every other row's signatures
/// after its own. A Server checks at most [`MAX_CHECKED`] signatures, and refuses a
/// creation whose unchecked statements hold a forget, so forgets go first and the rest
/// stop at that many. `None` when no row holds a signature.
fn join(mut rows: Vec<KeptServiceVersion>) -> Option<KeptServiceVersion> {
    rows.retain(|kept| !kept.signed.is_empty());
    rows.sort_by_key(|kept| std::cmp::Reverse(kept.kept_at));
    let mut rows = rows.into_iter();
    let mut joined = rows.next()?;
    for row in rows {
        for signed in row.signed {
            if !joined.signed.contains(&signed) {
                joined.signed.push(signed);
            }
        }
    }
    joined
        .signed
        .sort_by_key(|signed| !signed.open().is_ok_and(|body| body.forget_older));
    joined.signed.truncate(MAX_CHECKED);
    (!joined.signed.is_empty()).then_some(joined)
}

/// A creation of `spec` a probe checks: a slot no move uses.
fn probe_want(namespace: &Namespace, spec: &ResolvedServiceSpec) -> ContainerWant {
    ContainerWant::Running {
        container: RunTarget::New(NewContainer {
            slot: SlotKey {
                namespace: namespace.clone(),
                service: spec.name.clone(),
                kind: ContainerKind::ServiceContainer,
                creation_key: CreationKey::try_from(format!("kept-check:{}", spec.service_id))
                    .expect("a probe's slot key is short and nonempty"),
            },
            resolved_spec: spec.clone(),
            r#gen: Gen::FIRST,
            deployment_id: None,
            registry_auth: None,
            registry_login: None,
            image_prepared: true,
            answer: AnswerWhen::Started,
            image_id: None,
            replaces: None,
            source_built: None,
        }),
        rotation: RunRotation::Pending,
        run: None,
    }
}

/// Whether `kept` signs `spec` in `namespace`, by the digest its Server checks: the
/// spec's own, or its source's when the versions sign the source its image was built from.
fn keeps(kept: &KeptServiceVersion, namespace: &Namespace, spec: &ResolvedServiceSpec) -> bool {
    let built = (kept.source_built.as_ref()).filter(|built| runs_built(built, spec));
    kept.namespace == *namespace && digest(namespace, spec, built) == Some(kept.digest)
}

fn digest(
    namespace: &Namespace,
    spec: &ResolvedServiceSpec,
    built: Option<&SourceBuilt>,
) -> Option<PayloadDigest> {
    let mut spec = spec.to_requested();
    if let Some(built) = built {
        spec.container.image = built.source.image().ok()?;
    }
    PayloadDigest::of(&spec, namespace).ok()
}

fn runs_built(built: &SourceBuilt, spec: &ResolvedServiceSpec) -> bool {
    BuiltImageDigest::named_by(&spec.container.image) == Some(built.image)
}

/// The proof each Service an automatic deploy rule built carries to every Server, in
/// place of a person's signed version, and the verified builds the Servers issued for
/// them, which every clone of the Deploy's client shares.
#[derive(Clone, Debug, Default)]
pub struct RuleProofs {
    /// Each Service's proof, with the login its Server pulls with under a registry rule.
    rules: BTreeMap<ServiceName, KeptRule>,
    issued: Arc<Mutex<BTreeMap<ServiceName, VerifiedBuild>>>,
}

impl RuleProofs {
    pub fn insert(&mut self, service: ServiceName, rule: KeptRule) {
        self.rules.insert(service, rule);
    }

    #[must_use]
    pub fn contains(&self, service: &ServiceName) -> bool {
        self.rules.contains_key(service)
    }

    pub fn share(&mut self, rule: &ployz_core::authority::AutoDeployRule) {
        for service in &rule.services {
            let Some(kept) = (service.image_from.as_ref()).and_then(|from| self.rules.get(from))
            else {
                continue;
            };
            let picked_elsewhere = kept.proof.claim.as_ref().is_some_and(|claim| {
                matches!(&claim.authority, CommitAuthority::Selected(selected)
                    if selected.open().is_ok_and(|picked| !picked.run_services.contains(&service.name)))
            });
            if picked_elsewhere {
                continue;
            }
            let kept = kept.clone();
            self.rules.entry(service.name.clone()).or_insert(kept);
        }
    }

    /// Each Service a rule's proof covers.
    pub fn services(&self) -> impl Iterator<Item = &ServiceName> {
        self.rules.keys()
    }

    /// Each Service a registry rule's proof covers, which only a Server that checks one
    /// admits.
    pub fn registry_services(&self) -> impl Iterator<Item = &ServiceName> {
        self.rules
            .iter()
            .filter(|(_, kept)| kept.proof.evidence == RuleEvidence::Registry)
            .map(|(service, _)| service)
    }

    /// The proof a change of `want` carries: its Service's, none for a Service no rule
    /// covers, or for a step on a Container named only by ID, any of the Deploy's, since such a step needs only the rule's
    /// Environment. Once a Server issued a verified build for that Service, the proof
    /// carries it in place of the token, which may have expired since: a pre-deploy hook
    /// can outlast it.
    fn carried(&self, want: &ContainerWant) -> Option<KeptRule> {
        let service = match want {
            ContainerWant::Running {
                container: RunTarget::New(new),
                ..
            } => Some(&new.slot.service),
            ContainerWant::Held { container, .. }
            | ContainerWant::Out { container, .. }
            | ContainerWant::Stopped { container, .. }
            | ContainerWant::Gone { container, .. }
            | ContainerWant::Running {
                container: RunTarget::Existing(container),
                ..
            } => match container {
                ContainerLocator::Key(slot) => Some(&slot.service),
                ContainerLocator::Id(_) => None,
            },
        };
        let (service, kept) = match service {
            Some(service) => self.rules.get_key_value(service)?,
            None => self.rules.iter().next()?,
        };
        let mut kept = kept.clone();
        let issued = self
            .issued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(verified) = issued.get(service) {
            kept.proof.evidence = RuleEvidence::Verified(*verified);
        }
        Some(kept)
    }
}

impl Approvals {
    /// Hand each Service's creations the versions signed for their spec, each with the
    /// parentless versions it names as its parent, in the order given, and each change the
    /// rule's proof for its Service, in place of a person's signed version.
    #[must_use]
    pub fn signed(versions: Vec<Signed<ServiceVersion>>, proofs: RuleProofs) -> Self {
        let mut by_service: BTreeMap<ServiceName, Vec<_>> = BTreeMap::new();
        for version in versions {
            if let Ok(body) = version.open() {
                by_service.entry(body.service).or_default().push(Kept {
                    digest: body.digest,
                    parent: body.parent,
                    version,
                });
            }
        }
        Self {
            proofs,
            versions: Versions::ByService(by_service),
            built: BTreeMap::new(),
            leases: Leased::None,
        }
    }

    /// Read each new creation's versions from the Servers, by the digest of its own spec.
    #[must_use]
    pub fn kept(kept: KeptVersions) -> Self {
        Self {
            proofs: RuleProofs::default(),
            versions: Versions::Kept(kept),
            built: BTreeMap::new(),
            leases: Leased::None,
        }
    }

    /// Carry each Machine's lease in `leases` on every change sent to it.
    #[must_use]
    pub fn leased(mut self, leases: BTreeMap<MachineId, DeployLease>) -> Self {
        self.leases = Leased::Held(leases);
        self
    }

    /// The lease a change sent to `machine` carries.
    ///
    /// # Errors
    /// Refuses `machine` when the run leased others and holds no lease there.
    pub(crate) fn lease(&self, machine: &MachineId) -> Result<Option<DeployLease>, RpcError> {
        match &self.leases {
            Leased::None => Ok(None),
            Leased::Held(leases) => leases.get(machine).cloned().map(Some).ok_or_else(|| {
                RpcError::unavailable(
                    "This Deploy holds no lease on this Server, so it sends it nothing.",
                )
            }),
        }
    }

    pub fn note_source_built(&mut self, service: ServiceName, built: SourceBuilt) {
        self.built.insert(service, built);
    }

    /// Keep the verified build a Server issued for a creation of `service`, when the
    /// Deploy carried that Service's proof.
    pub(super) fn note_issued(&self, service: &ServiceName, verified: VerifiedBuild) {
        let proofs = &self.proofs;
        if proofs.rules.contains_key(service) {
            proofs
                .issued
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(service.clone(), verified);
        }
    }

    /// The signed versions of each Service not in `copied`, by Service, without the
    /// parentless ones they edit.
    pub(super) fn uncopied(
        &self,
        copied: &BTreeSet<&ServiceName>,
    ) -> BTreeMap<ServiceName, Vec<Signed<ServiceVersion>>> {
        let Versions::ByService(by_service) = &self.versions else {
            return BTreeMap::new();
        };
        by_service
            .iter()
            .filter(|(service, _)| !copied.contains(service))
            .map(|(service, kept)| {
                let versions = kept
                    .iter()
                    .filter(|version| {
                        version.parent.is_some()
                            || !(kept.iter()).any(|edit| edit.parent == Some(version.digest))
                    })
                    .take(MAX_PRESENTED)
                    .map(|kept| kept.version.clone())
                    .collect();
                (service.clone(), versions)
            })
            .collect()
    }

    pub(super) async fn carried(&self, machine: &MachineId, want: &ContainerWant) -> Carried {
        let (versions, source_built) = match (want, &self.versions) {
            (
                ContainerWant::Running {
                    container: RunTarget::New(new),
                    ..
                },
                Versions::ByService(by_service),
            ) => {
                let built = (self.built.get(&new.slot.service))
                    .filter(|built| runs_built(built, &new.resolved_spec));
                let digest = digest(&new.slot.namespace, &new.resolved_spec, built);
                let kept = by_service
                    .get(&new.slot.service)
                    .map_or(&[][..], Vec::as_slice);
                let parents: Vec<PayloadDigest> = kept
                    .iter()
                    .filter(|kept| Some(kept.digest) == digest)
                    .filter_map(|kept| kept.parent)
                    .collect();
                // A Server takes an edit only beside the parentless version it edits.
                let versions = kept
                    .iter()
                    .filter(|kept| {
                        Some(kept.digest) == digest
                            || (kept.parent.is_none() && parents.contains(&kept.digest))
                    })
                    .take(MAX_PRESENTED)
                    .map(|kept| kept.version.clone())
                    .collect();
                (versions, built.cloned())
            }
            (
                ContainerWant::Running {
                    container: RunTarget::New(new),
                    ..
                },
                Versions::Kept(kept),
            ) => kept.carried(new).await,
            (
                ContainerWant::Running { .. }
                | ContainerWant::Held { .. }
                | ContainerWant::Out { .. }
                | ContainerWant::Stopped { .. }
                | ContainerWant::Gone { .. },
                _,
            ) => (Vec::new(), None),
        };
        Carried {
            rule: self.proofs.carried(want),
            versions,
            source_built,
            deploy_lease: self.lease(machine).ok().flatten(),
        }
    }
}

#[cfg(test)]
#[path = "approvals_tests.rs"]
mod tests;
