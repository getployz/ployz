use std::{io, sync::Arc};

use ployz_core::{
    ClientKey, ContainerId, ContainerKind, ContainerLocator, ContainerNow, ContainerWant,
    DeviceCode, Namespace, NewContainer, QualifiedService, ResolvedServiceSpec, RunTarget, Sealing,
    authority::{
        Approver, AuthorityRefusal, Budget, MismatchField, PayloadDigest, Reach, RuleId, RuleProof,
        ServiceVersion, Signed, SigningPublicKey, SourceBuilt, Timestamp, TrustedKeys, ValueReach,
        VerifiedBuild, VersionFacts, VersionId, deploy::Creation, version,
    },
};
use ployz_decide::{
    replaced_version::Repeated,
    rule_mark::Mark,
    service_floor::{self, Refused, Signature},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{
    Caller, Checked, ConsumptionLog, Error, FullCaller, LocalMachine, LogUnavailable, RecordOwner,
    Scope, container::never_started, rule_deploy::superseded_by_held,
};
use crate::docker::{ContainerRuntime, KeptVersion};

/// Who admitted a Container, and when, kept with it for as long as it exists.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum AdmittedBy {
    /// The keys whose signature admitted it, never empty, each with the newest time it
    /// signed: the signers of its versions, or the Device whose own connection asked, at
    /// the time it asked. Each one covered all of `reach` alone.
    Keys {
        service: QualifiedService,
        keys: Vec<(KeptKey, Timestamp)>,
        /// What the Container reaches, which a key must still cover alone at a start.
        /// `None` for a Container kept before this was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reach: Option<Reach>,
    },
    /// An automatic deploy rule at one generation, signed by `signer`. It admits while
    /// that key is trusted, and until the copy first runs only while the rule stands at
    /// that generation, as [`Standing::rule_live`] decides.
    Rule {
        service: QualifiedService,
        signer: KeptKey,
        rule: RuleId,
        generation: u64,
        issued_at: Timestamp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<KeptSelected>,
        /// The build of the branch's newest commit it runs, as this Machine's memory of
        /// versions names it. `None` while a Server from before that memory is in the Cluster.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<VersionId>,
    },
    /// This Server's own socket, or the daemon itself, at the time it asked.
    Local {
        service: QualifiedService,
        at: Timestamp,
    },
    #[serde(rename = "free")]
    Legacy,
}

impl AdmittedBy {
    fn allows_creation(&self, namespace: &Namespace) -> bool {
        match self {
            Self::Keys { .. } | Self::Rule { .. } => true,
            Self::Local { .. } => *namespace == Namespace::system(),
            Self::Legacy => false,
        }
    }

    pub(crate) fn admission(&self) -> ployz_core::Admission {
        match self {
            Self::Keys { .. } | Self::Rule { .. } | Self::Local { .. } => {
                ployz_core::Admission::Signed
            }
            Self::Legacy => ployz_core::Admission::Free,
        }
    }

    /// The build of a branch's newest commit it runs, where a rule admitted one.
    pub(crate) const fn rule_build(&self) -> Option<VersionId> {
        match self {
            Self::Rule { build, .. } => *build,
            Self::Keys { .. } | Self::Local { .. } | Self::Legacy => None,
        }
    }

    /// What the Container's observation reports, which names and hostnames read. A key or
    /// a rule keeps its name signed. This Machine's own socket counts as free for names,
    /// since no Device signed it.
    pub(crate) fn name_admission(&self) -> ployz_core::Admission {
        match self {
            Self::Keys { .. } | Self::Rule { .. } => ployz_core::Admission::Signed,
            Self::Local { .. } | Self::Legacy => ployz_core::Admission::Free,
        }
    }
}

/// Whether an admission keeps what it decided: a floor a forget raised, a rule's newer
/// generation and a hook's place. A check answers the same and keeps none of them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admit {
    Record,
    Check,
    CheckWithoutPull,
}

/// A key that admitted a Container.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptKey {
    Device(SigningPublicKey),
    Passkey(DeviceCode),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptSelected {
    pub(crate) signer: KeptKey,
    pub(crate) issued_at: Timestamp,
}

impl KeptKey {
    fn trusted(self, trusted: &TrustedKeys) -> bool {
        trusted.of(&self.approver()).is_some()
    }

    fn untrusted(self) -> AuthorityRefusal {
        match self {
            Self::Device(key) => AuthorityRefusal::UnknownKey { key },
            Self::Passkey(_) => AuthorityRefusal::UnknownPasskey,
        }
    }

    pub(super) const fn approver(self) -> Approver {
        match self {
            Self::Device(key) => Approver::Signing(key),
            Self::Passkey(code) => Approver::Passkey(code),
        }
    }
}

impl From<Approver> for KeptKey {
    fn from(approver: Approver) -> Self {
        match approver {
            Approver::Signing(key) => Self::Device(key),
            Approver::Passkey(code) => Self::Passkey(code),
        }
    }
}

/// What a kept admission is checked against each time it is used: the keys this Machine
/// trusts, its Services' floors and its automatic deploy rules, all read at the check.
#[derive(Clone)]
pub(crate) struct Standing {
    owner: RecordOwner,
    rules: Arc<ConsumptionLog>,
}

impl Standing {
    /// Whether `by` still admits here: one of its keys still covers its Service and all
    /// it reaches alone, as [`TrustedKeys::covers_kept`] decides, and signed at or after
    /// its Service's floor, and for a rule its signer is trusted and it was issued at or
    /// after the floor.
    ///
    /// # Errors
    /// The outer error is `unread`'s, when the record cannot be read. The inner one is the
    /// refusal: the first key's when none covers, the floor when every covering one is
    /// below it, and no Cluster identity when the Sealing Key file can't be read on a
    /// Machine that keeps a floor.
    pub(crate) async fn admits<E: From<LogUnavailable> + Send + 'static>(
        &self,
        by: &AdmittedBy,
        unread: fn(io::Error) -> E,
    ) -> Result<Result<(), AuthorityRefusal>, E> {
        if *by == AdmittedBy::Legacy {
            return Ok(Ok(()));
        }
        let record = self.owner.record();
        let trusted = record.trusted_keys();
        // Floors are kept by Cluster, so without the Sealing Key file this Machine can't
        // tell which apply, and refuses rather than read none.
        let cluster = match super::held_key(&self.owner, record.phase()) {
            Some(cluster) => Some(cluster),
            None if self.rules.keeps_floors(unread).await? => {
                return Ok(Err(AuthorityRefusal::NoClusterIdentity));
            }
            None => None,
        };
        let floor = async |service| -> Result<Option<Timestamp>, E> {
            match cluster {
                Some(cluster) => Ok(self
                    .rules
                    .floor(cluster, service, Timestamp::now(), unread)
                    .await?
                    .0),
                None => Ok(None),
            }
        };
        let stands = |at, floor: Option<Timestamp>| match floor {
            Some(below) if !service_floor::keys_stand([(true, at)], floor) => {
                Err(AuthorityRefusal::Forgotten { floor: below })
            }
            _ => Ok(()),
        };
        Ok(match by {
            AdmittedBy::Keys {
                service,
                keys,
                reach,
            } => {
                let floor = floor(service).await?;
                let covers =
                    |key: &KeptKey| trusted.covers_kept(&key.approver(), service, reach.as_ref());
                let held = keys.iter().map(|(key, at)| (covers(key).is_ok(), *at));
                match floor {
                    _ if service_floor::keys_stand(held, floor) => Ok(()),
                    Some(floor) if keys.iter().any(|(key, _)| covers(key).is_ok()) => {
                        Err(AuthorityRefusal::Forgotten { floor })
                    }
                    _ => Err(gone_key(
                        keys.first()
                            .and_then(|(key, _)| covers(key).err())
                            .unwrap_or(AuthorityRefusal::UnknownPasskey),
                    )),
                }
            }
            AdmittedBy::Rule {
                service,
                signer,
                issued_at,
                selected,
                ..
            } => match selected {
                _ if !signer.trusted(&trusted) => Err(signer.untrusted()),
                Some(selected) if !selected.signer.trusted(&trusted) => {
                    Err(gone_key(selected.signer.untrusted()))
                }
                _ => {
                    let floor = floor(service).await?;
                    stands(*issued_at, floor).and_then(|()| {
                        selected.map_or(Ok(()), |selected| stands(selected.issued_at, floor))
                    })
                }
            },
            AdmittedBy::Local { service, at } => stands(*at, floor(service).await?),
            AdmittedBy::Legacy => Ok(()),
        })
    }

    /// Whether `rule` still stands at `generation` here, which a copy it admitted needs
    /// until it first runs. A copy that ran needs nothing more of its rule.
    ///
    /// # Errors
    /// As [`Self::admits`]. The refusal is an ended rule, a generation a newer one
    /// replaced, or an admission for a rule this Machine has no mark of.
    pub(super) async fn rule_live<E: From<LogUnavailable> + Send + 'static>(
        &self,
        rule: RuleId,
        generation: u64,
        unread: fn(io::Error) -> E,
    ) -> Result<Result<(), AuthorityRefusal>, E> {
        let mark = Mark {
            generation,
            ended: false,
        };
        let field = match superseded_by_held(&self.owner.record(), rule, mark) {
            Some(field) => field,
            None => match self.rules.newest_rule_mark(rule, unread).await? {
                Some(newest) if newest.admits(generation) => return Ok(Ok(())),
                Some(newest) if newest.ended => MismatchField::EndedRule,
                Some(_) => MismatchField::Generation,
                None => MismatchField::Admission,
            },
        };
        Ok(Err(AuthorityRefusal::Mismatch { field }))
    }
}

/// A kept admission's refusal for keys this Machine no longer trusts, which says they
/// went away rather than that they never approved: a rotation or removal took them.
fn gone_key(refusal: AuthorityRefusal) -> AuthorityRefusal {
    if matches!(
        refusal,
        AuthorityRefusal::UnknownKey { .. } | AuthorityRefusal::UnknownPasskey
    ) {
        return AuthorityRefusal::Mismatch {
            field: MismatchField::KeptKey,
        };
    }
    refusal
}

/// The refusal for a time `admits` refused.
pub(super) fn floor_refusal(refused: Refused) -> AuthorityRefusal {
    match refused {
        Refused::Forgotten { floor } => AuthorityRefusal::Forgotten { floor },
        Refused::Ahead => AuthorityRefusal::Mismatch {
            field: MismatchField::SigningTime,
        },
    }
}

/// A spec this Machine admitted for a new Container, and who admitted it. A Container
/// opens Sealed values, and runs an image this Machine did not pull itself with no login,
/// only under a signature or Full access.
///
/// Only [`LocalMachine::admit_spec`] and [`LocalMachine::admit_volume_start`] make one
/// for a caller's spec.
#[derive(Clone)]
pub struct AdmittedSpec {
    /// A hash of the namespace and the whole spec. Every spec has one, where a spec
    /// holding a negative number has no [`PayloadDigest`].
    spec: [u8; 32],
    by: AdmittedBy,
    standing: Option<Standing>,
    /// What this Machine issued for a rule build it checked online to admit the spec.
    verified: Option<VerifiedBuild>,
    hook: Option<super::rule_deploy::HookPlace>,
    /// A preview Writer's image, inspected once at its start's admission, which the check
    /// before the promote and the create read again.
    preview_image: Option<crate::docker::PreviewImage>,
    /// The image a registry rule's pull placed here, which every Container this admission
    /// makes, adopts or starts must run.
    pin: Option<ployz_core::ImageDigest>,
    /// The signed versions that admitted it, or the push it runs, which its create keeps.
    kept: Option<KeptVersion>,
    /// Whether it is another copy of a version its rule already ran, so the create doesn't
    /// need that rule to stand still.
    repeats: bool,
    /// What it repeats of the copies already serving, whoever approved them.
    repeated: Repeated,
}

impl std::fmt::Debug for AdmittedSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdmittedSpec")
            .field("by", &self.by)
            .finish_non_exhaustive()
    }
}

impl AdmittedSpec {
    fn hash(
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
    ) -> Result<[u8; 32], AuthorityRefusal> {
        let body =
            serde_json::to_vec(&(namespace, spec)).map_err(|_| AuthorityRefusal::Mismatch {
                field: MismatchField::Payload,
            })?;
        Ok(Sha256::digest(&body).into())
    }

    /// A reserved spec this daemon built itself, which no caller chose.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] when the spec cannot be written as JSON.
    pub(super) fn own(namespace: &Namespace, spec: &ResolvedServiceSpec) -> Result<Self, Error> {
        Ok(Self {
            spec: Self::hash(namespace, spec).map_err(Error::DeployRefused)?,
            by: AdmittedBy::Local {
                service: QualifiedService::new(namespace.clone(), spec.name.clone()),
                at: Timestamp::now(),
            },
            standing: None,
            verified: None,
            hook: None,
            preview_image: None,
            pin: None,
            kept: None,
            repeats: false,
            repeated: Repeated::default(),
        })
    }

    /// Whether a signature or Full access stands behind the spec.
    pub(crate) fn signed(&self) -> bool {
        self.by != AdmittedBy::Legacy
    }

    pub(crate) fn by(&self) -> &AdmittedBy {
        &self.by
    }

    /// What the Container it makes reports, which names and hostnames read.
    pub(crate) fn admission(&self) -> ployz_core::Admission {
        self.by.name_admission()
    }

    #[must_use]
    pub fn verified(&self) -> Option<VerifiedBuild> {
        self.verified
    }

    /// The place a hook's push takes when its create runs, for a hook a rule admitted.
    pub(crate) fn hook(&self) -> Option<&super::rule_deploy::HookPlace> {
        self.hook.as_ref()
    }

    /// The image a preview Writer's start inspected, which its create runs by ID.
    pub(crate) fn preview_image(&self) -> Option<&crate::docker::PreviewImage> {
        self.preview_image.as_ref()
    }

    /// The image this admission's Container must run, as this Machine pulled it for a
    /// registry rule.
    pub(crate) fn pin(&self) -> Option<&ployz_core::ImageDigest> {
        self.pin.as_ref()
    }

    /// The signed versions that admitted the spec, which its create keeps.
    pub(crate) fn kept(&self) -> Option<&KeptVersion> {
        self.kept.as_ref()
    }

    pub(crate) const fn repeated(&self) -> &Repeated {
        &self.repeated
    }

    /// Whether the admission covers opening `value`: a version's signers covered the
    /// Sealed parts it kept, and a rule's signer or Full access covers every one.
    pub(crate) fn opens(&self, value: &ValueReach) -> bool {
        match &self.by {
            AdmittedBy::Keys { reach, .. } => reach
                .as_ref()
                .is_some_and(|reach| reach.values.contains(value)),
            AdmittedBy::Rule { .. } | AdmittedBy::Local { .. } => true,
            AdmittedBy::Legacy => false,
        }
    }

    /// Whether the admission still holds, checked again right before Docker creates the
    /// Container: a key that admitted it may have been removed, or a newer generation of
    /// its rule may have arrived, during the image pull.
    ///
    /// # Errors
    /// As [`Standing::admits`] and [`Standing::rule_live`].
    pub(crate) async fn still_holds<E: From<LogUnavailable> + Send + 'static>(
        &self,
        unread: fn(io::Error) -> E,
    ) -> Result<Result<(), AuthorityRefusal>, E> {
        match &self.standing {
            Some(standing) => match (standing.admits(&self.by, unread).await?, &self.by) {
                (
                    Ok(()),
                    AdmittedBy::Rule {
                        rule, generation, ..
                    },
                ) if !self.repeats => standing.rule_live(*rule, *generation, unread).await,
                (admitted, _) => Ok(admitted),
            },
            None => Ok(Ok(())),
        }
    }

    /// Whether this is the admission of `spec` in `namespace`.
    pub(crate) fn covers(&self, namespace: &Namespace, spec: &ResolvedServiceSpec) -> bool {
        self.by.allows_creation(namespace) && Self::hash(namespace, spec) == Ok(self.spec)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn test_signed(namespace: &Namespace, spec: &ResolvedServiceSpec) -> Self {
        if *namespace == Namespace::system() {
            Self::own(namespace, spec).unwrap()
        } else {
            Self::test_keyed(namespace, spec)
        }
    }

    /// `spec` admitted by a Device's signature, for a test that needs a Container another
    /// key made.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn test_keyed(namespace: &Namespace, spec: &ResolvedServiceSpec) -> Self {
        Self {
            by: AdmittedBy::Keys {
                service: QualifiedService::new(namespace.clone(), spec.name.clone()),
                keys: Vec::new(),
                // The fixture can create either kind, so include the hook environment too.
                reach: Some(Reach::of(ContainerKind::PreDeployHook, spec).unwrap()),
            },
            ..Self::own(namespace, spec).unwrap()
        }
    }

    /// A version's admission of no spec in particular that reaches `reach`, for a test
    /// that opens values directly.
    #[cfg(test)]
    pub(crate) fn test_reaching(reach: Reach) -> Self {
        Self {
            spec: [0; 32],
            by: AdmittedBy::Keys {
                service: QualifiedService::parse("app/web").unwrap(),
                keys: Vec::new(),
                reach: Some(reach),
            },
            standing: None,
            verified: None,
            hook: None,
            preview_image: None,
            pin: None,
            kept: None,
            repeats: false,
            repeated: Repeated::default(),
        }
    }

    /// An admission of no spec in particular, for a test that opens values directly.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn test_unbound(signed: bool) -> Self {
        Self {
            spec: [0; 32],
            by: if signed {
                AdmittedBy::Local {
                    service: QualifiedService::parse("app/web").unwrap(),
                    at: Timestamp::now(),
                }
            } else {
                AdmittedBy::Legacy
            },
            standing: None,
            verified: None,
            hook: None,
            preview_image: None,
            pin: None,
            kept: None,
            repeats: false,
            repeated: Repeated::default(),
        }
    }
}

impl LocalMachine {
    /// Decide whether `want` may make its Container, under the `versions` and the
    /// Operator's `rule` the caller brought, keeping what `admit` says. `None` is the
    /// answer for a want that makes none. A hook that already exists is never started
    /// again for an Operator, checked here and again under the turn of the start, by
    /// [`Checked::start_kept`].
    ///
    /// A version that admits the spec records its signers, so removing them stops a later
    /// start. A rule can also admit the creation, and so does a copy it ran of the same
    /// version that is still in rotation, as [`Self::repeated`] finds. Otherwise only a Full
    /// Device or a local system creation qualifies. The scope is the caller's as the keys
    /// stand now, and what this keeps is checked again under the turn right before Docker
    /// creates, so a key removed in between makes nothing.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] or [`Error::RuleDeployRefused`] naming what the
    /// creation lacks, [`Error::ApprovalRecord`] when the rule record cannot be read or
    /// written, and [`Error::DockerUnavailable`] or [`Error::Docker`] when a Container to
    /// start cannot be read.
    pub async fn admit_spec(
        &self,
        want: &ContainerWant,
        rule: Option<&RuleProof>,
        versions: &[Signed<ServiceVersion>],
        admit: Admit,
    ) -> Result<Option<AdmittedSpec>, Error> {
        if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = want
        {
            self.refuse_kept_registry(&new.resolved_spec.ports)?;
        }
        let mut admitted = Box::pin(self.approved_spec(want, rule, versions, admit)).await?;
        if admit == Admit::Record
            && let Some(admitted) = &mut admitted
            && let ContainerWant::Running {
                container: RunTarget::New(new),
                ..
            } = want
            && new.slot.kind == ContainerKind::ServiceContainer
        {
            admitted.repeated =
                (self.repeats_serving(&new.slot.namespace, &new.resolved_spec)).await?;
        }
        Ok(admitted)
    }

    async fn approved_spec(
        &self,
        want: &ContainerWant,
        rule: Option<&RuleProof>,
        versions: &[Signed<ServiceVersion>],
        admit: Admit,
    ) -> Result<Option<AdmittedSpec>, Error> {
        let ContainerWant::Running { container, .. } = want else {
            return Ok(None);
        };
        let scope = self.scope_now()?;
        let new = match container {
            RunTarget::New(new) => new,
            RunTarget::Existing(locator) => {
                // Refused here as well as under the turn, so an Operator naming a hook that
                // already runs, which no start reaches, is refused too.
                if let Scope::Operator = scope {
                    self.refuse_hook_start(locator).await?;
                }
                return Ok(None);
            }
        };
        let refused = |refusal: AuthorityRefusal| {
            tracing::warn!(
                kind = %new.slot.kind,
                "spec refused for {}: {refusal}",
                new.slot.service,
            );
            Error::DeployRefused(refusal.naming_volume(&new.resolved_spec))
        };
        let spec = AdmittedSpec::hash(&new.slot.namespace, &new.resolved_spec).map_err(refused)?;
        let admitted = |by, verified, hook, pin, kept| {
            Ok(Some(AdmittedSpec {
                spec,
                by,
                standing: Some(self.standing()),
                verified,
                hook,
                preview_image: None,
                pin,
                kept,
                repeats: false,
                repeated: Repeated::default(),
            }))
        };
        // One budget for every signature this attempt opens, whichever proof carries it.
        let mut budget = Budget::default();
        let mut unapproved = None;
        let mut unruled = None;
        // Docker makes the spec's own Service, so its floor is the one a later start reads.
        let service =
            QualifiedService::new(new.slot.namespace.clone(), new.resolved_spec.name.clone());
        if !versions.is_empty() {
            match self
                .approved_versions(new, &service, versions, &mut budget, admit)
                .await?
            {
                Ok((by, digest, verified)) => {
                    let signers: Vec<Approver> = match &by {
                        AdmittedBy::Keys { keys, .. } => {
                            keys.iter().map(|(key, _)| key.approver()).collect()
                        }
                        AdmittedBy::Rule { .. } | AdmittedBy::Local { .. } | AdmittedBy::Legacy => {
                            Vec::new()
                        }
                    };
                    let kept =
                        KeptVersion::of(digest, &verified, &signers, new.source_built.clone());
                    return admitted(by, None, None, None, Some(kept));
                }
                // A creation at Full access would hide that the forget failed.
                Err(refusal) if asks_to_forget(versions, &self.record().trusted_keys()) => {
                    return Err(refused(refusal));
                }
                Err(refusal) => unapproved = Some(refusal),
            }
        }
        // A rule's proof is read before Full access, so a rule deploy through this Server's
        // own socket keeps its name as it does from anywhere else.
        if let Some(rule) = rule {
            match self
                .admit_rule_deploy_online(want, rule, &mut budget, admit)
                .await
            {
                Ok(admitted_rule) => {
                    return admitted(
                        admitted_rule.by,
                        admitted_rule.verified,
                        admitted_rule.hook,
                        admitted_rule.pin,
                        admitted_rule.kept,
                    );
                }
                Err(error @ Error::RuleDeployRefused(_)) if matches!(scope, Scope::Full(_)) => {
                    unruled = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        if let Scope::Full(full) = scope {
            let reach = Reach::of(new.slot.kind, &new.resolved_spec).map_err(|_| {
                refused(AuthorityRefusal::Mismatch {
                    field: MismatchField::Payload,
                })
            })?;
            let by = self.full_access(full, service.clone(), reach).await?;
            if by.allows_creation(&new.slot.namespace) {
                return admitted(by, None, None, None, None);
            }
        }
        let repeated = match new.slot.kind {
            ContainerKind::ServiceContainer => self.repeated(&service, &new.resolved_spec).await?,
            ContainerKind::PreDeployHook => None,
        };
        let Some(by) = repeated else {
            return Err(match (unapproved, unruled) {
                (Some(refusal), _) => refused(refusal),
                (None, Some(error)) => error,
                (None, None) => refused(AuthorityRefusal::NeedsSignature),
            });
        };
        self.standing()
            .admits(&by, Error::ApprovalRecord)
            .await?
            .map_err(refused)?;
        tracing::info!("{service} admitted as another copy of what its automatic deploy rule runs");
        Ok(
            admitted(by, None, None, None, None)?.map(|admitted| AdmittedSpec {
                repeats: true,
                ..admitted
            }),
        )
    }

    /// The admission of `new`'s spec under `versions`: every key that signed one of them,
    /// among those this Machine trusts, with the newest time it signed one that
    /// `service`'s floor and this Machine's clock admit, and what the spec reaches, which
    /// each covers alone. A version marked to forget raises the floor here first, in
    /// the transaction that reads it.
    ///
    /// # Errors
    /// The outer error is [`Error::ApprovalRecord`], when the floor cannot be read or
    /// written. The inner one is the refusal of the versions, or of the first time
    /// refused.
    async fn approved_versions(
        &self,
        new: &NewContainer,
        service: &QualifiedService,
        versions: &[Signed<ServiceVersion>],
        budget: &mut Budget,
        admit: Admit,
    ) -> Result<
        Result<(AdmittedBy, PayloadDigest, Vec<Signed<ServiceVersion>>), AuthorityRefusal>,
        Error,
    > {
        self.versions_admit(
            (
                &new.slot.namespace,
                creation(new),
                new.source_built.as_ref(),
            ),
            service,
            versions,
            budget,
            admit,
        )
        .await
    }

    pub(crate) async fn source_versions_admit(
        &self,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        versions: &[Signed<ServiceVersion>],
    ) -> Result<Result<(), AuthorityRefusal>, Error> {
        let creation = Creation {
            service: &spec.name,
            kind: ContainerKind::ServiceContainer,
            spec,
        };
        let service = QualifiedService::new(namespace.clone(), spec.name.clone());
        let admitted = self
            .versions_admit(
                (namespace, creation, None),
                &service,
                versions,
                &mut Budget::default(),
                Admit::Check,
            )
            .await?;
        Ok(admitted.map(|_| ()))
    }

    pub(super) async fn versions_admit(
        &self,
        (namespace, creation, built): (&Namespace, Creation<'_>, Option<&SourceBuilt>),
        service: &QualifiedService,
        versions: &[Signed<ServiceVersion>],
        budget: &mut Budget,
        admit: Admit,
    ) -> Result<
        Result<(AdmittedBy, PayloadDigest, Vec<Signed<ServiceVersion>>), AuthorityRefusal>,
        Error,
    > {
        let record = self.record();
        let cluster = self.cluster_key(record.phase());
        if let Some(built) = built
            && !self
                .held_sealing_key(record.phase())
                .is_some_and(|key| key.made_source_built(built))
        {
            return Ok(Err(AuthorityRefusal::Mismatch {
                field: MismatchField::SourceBuild,
            }));
        }
        let trusted = record.trusted_keys();
        let facts = VersionFacts {
            cluster,
            trusted: &trusted,
            namespace,
            creation,
            built,
        };
        let approved = match version::verify(versions, &facts, budget) {
            Ok(approved) => approved,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let approved = match self
            .without_replaced(namespace, creation.spec, approved)
            .await?
        {
            Ok(approved) => approved,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let Some(cluster) = cluster else {
            return Ok(Err(AuthorityRefusal::NoClusterIdentity));
        };
        let signatures: Vec<_> = approved
            .by
            .iter()
            .map(|approved| Signature {
                key: KeptKey::from(approved.by.clone()),
                at: approved.floor_at,
                signed: approved.signed_at,
                forget: approved.forget_older,
            })
            .collect();
        let records = self.owner().watch();
        let now = move || {
            let current = records.borrow();
            if !Arc::ptr_eq(&record, &current)
                && (current.passkeys != record.passkeys
                    || current.grants != record.grants
                    || !current.devices().eq(record.devices()))
            {
                return Err(Error::DirectoryUnavailable);
            }
            Ok(Timestamp::now())
        };
        let keys = match self
            .approvals
            .admit_versions(cluster, service, signatures, now, admit)
            .await?
        {
            Ok(keys) => keys,
            Err(refused) => return Ok(Err(refused)),
        };
        tracing::info!(
            kind = %creation.kind,
            "{} admitted by signed version from {:?} digest={}",
            creation.service,
            keys,
            approved.digest.short(),
        );
        Ok(Ok((
            AdmittedBy::Keys {
                service: service.clone(),
                keys,
                reach: Some(approved.reach),
            },
            approved.digest,
            approved.verified,
        )))
    }

    /// What a kept admission is checked against when it is used.
    pub(super) fn standing(&self) -> Standing {
        Standing {
            owner: self.owner.clone(),
            rules: Arc::clone(&self.approvals),
        }
    }

    /// Who a Full access creation of `service` is kept under: the Device whose own
    /// connection asked, so removing that Device ends it, or this Server's own socket. Its
    /// time is this Machine's floored clock, or the Service's floor when that is later, so
    /// a creation after a forget is never below it.
    ///
    /// # Errors
    /// Returns [`Error::NeedsFullScope`] when the connection's key is no longer a Device
    /// here: it was removed after the call arrived, and [`Error::ApprovalRecord`] when the
    /// floor cannot be read.
    async fn full_access(
        &self,
        full: FullCaller,
        service: QualifiedService,
        reach: Reach,
    ) -> Result<AdmittedBy, Error> {
        let record = self.record();
        let at = match self.cluster_key(record.phase()) {
            Some(cluster) => {
                let (floor, now) = self
                    .approvals
                    .floor(cluster, &service, Timestamp::now(), Error::ApprovalRecord)
                    .await?;
                floor.map_or(now, |floor| floor.max(now))
            }
            None => Timestamp::now(),
        };
        let Caller::Management(remote) = full.caller() else {
            return Ok(AdmittedBy::Local { service, at });
        };
        record
            .devices()
            .find(|device| ClientKey::from(*device) == remote)
            .map(|device| AdmittedBy::Keys {
                service,
                keys: vec![(KeptKey::Device(device.into()), at)],
                reach: Some(reach),
            })
            .ok_or(Error::NeedsFullScope)
    }

    /// A hook runs once, when it is created: no Operator starts one again.
    async fn refuse_hook_start(&self, locator: &ContainerLocator) -> Result<(), Error> {
        match self.container_now(locator).await? {
            ContainerNow::Present(observed) if observed.kind == ContainerKind::PreDeployHook => {
                Err(Error::DeployRefused(AuthorityRefusal::Mismatch {
                    field: MismatchField::HookRun,
                }))
            }
            ContainerNow::Present(_) | ContainerNow::Absent { .. } => Ok(()),
        }
    }

    pub(super) fn cluster_key(
        &self,
        phase: ployz_core::LocalMachinePhase,
    ) -> Option<ployz_core::SealingPublicKey> {
        self.held_sealing(phase).and_then(Sealing::held_key)
    }
}

impl Checked {
    /// Start `id`, refused on any Server but its home when it is a preview's. An Operator's
    /// start is also refused when the admission kept with the Container no longer stands
    /// here, as [`Standing::admits`] decides, and when this Machine kept no admission for
    /// it. Docker's start refuses it beside another running holder of its Provisioned
    /// Volume, as [`crate::docker::holder::start`] decides.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] for a refused start, [`Error::ApprovalRecord`]
    /// when the rule marks cannot be read, [`crate::docker::Error::VolumeHeld`] beside a
    /// running holder, and the Docker error of a start that fails.
    pub(super) async fn start_checked(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        run: Option<&ployz_core::DeploymentLogId>,
    ) -> Result<(), Error> {
        if let Some(preview) = containers
            .lifecycle()
            .namespace_of(id)
            .await?
            .as_ref()
            .and_then(ployz_core::PreviewNamespace::of)
        {
            preview
                .admit_on(&self.record().id())
                .map_err(Error::PreviewRefused)?;
            self.admit_preview_runs(preview.namespace()).await?;
        }
        if let Scope::Operator = self.scope()
            && let Some(refusal) = self.operator_start_refusal(containers, id, run).await?
        {
            tracing::warn!(container = %id, "start refused: {refusal}");
            return Err(Error::DeployRefused(refusal));
        }
        containers
            .lifecycle()
            .start_unless(id, |inspected| {
                let mounts_pool = inspected.mounts_driver(ployz_core::PROVISIONED_VOLUME_DRIVER);
                async move {
                    if mounts_pool {
                        self.refuse_without_pool().await
                    } else {
                        Ok(())
                    }
                }
            })
            .await
    }

    /// Start `id`, a Container this Machine already holds that no create of this request
    /// made, as [`Self::start_checked`] does, after [`Self::refuse_operator_hook`].
    ///
    /// # Errors
    /// As [`Self::refuse_operator_hook`] and [`Self::start_checked`].
    pub(super) async fn start_kept(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        run: Option<&ployz_core::DeploymentLogId>,
    ) -> Result<(), Error> {
        self.refuse_operator_hook(id).await?;
        self.start_checked(containers, id, run).await
    }

    /// A hook runs once, when it is created: no Operator starts one this Machine already
    /// holds again.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] for an Operator's start of a hook, and
    /// [`Error::Docker`] when the Container cannot be read.
    pub(super) async fn refuse_operator_hook(&self, id: &ContainerId) -> Result<(), Error> {
        match self.scope() {
            Scope::Operator => self.refuse_hook_start(&ContainerLocator::Id(*id)).await,
            Scope::Full(_) => Ok(()),
        }
    }
}

impl LocalMachine {
    pub(super) async fn operator_start_refusal(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        run: Option<&ployz_core::DeploymentLogId>,
    ) -> Result<Option<AuthorityRefusal>, Error> {
        if let Some(by) = containers.lifecycle().admitted_by(id).await? {
            let standing = self.standing();
            if let Err(refusal) = standing.admits(&by, Error::ApprovalRecord).await? {
                return Ok(Some(refusal));
            }
            return self.first_run_refusal(containers, id, &by).await;
        }
        let handed_off = match run {
            Some(run) => containers
                .observation()
                .handoff(id)
                .await?
                .is_some_and(|handoff| handoff.run == *run),
            None => false,
        };
        Ok((!handed_off).then_some(AuthorityRefusal::Mismatch {
            field: MismatchField::KeptAdmission,
        }))
    }

    /// Why `id`, kept under a rule and never run, may not run for the first time: its rule
    /// moved on, and no copy of the same version serves.
    async fn first_run_refusal(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        by: &AdmittedBy,
    ) -> Result<Option<AuthorityRefusal>, Error> {
        let AdmittedBy::Rule {
            service,
            rule,
            generation,
            ..
        } = by
        else {
            return Ok(None);
        };
        let observed = containers
            .observation()
            .inspect_managed(id, &self.record().id())
            .await?;
        if !never_started(&observed) {
            return Ok(None);
        }
        let live = self
            .standing()
            .rule_live(*rule, *generation, Error::ApprovalRecord)
            .await?;
        let Err(refusal) = live else {
            return Ok(None);
        };
        let repeats = observed.kind == ContainerKind::ServiceContainer
            && self
                .repeated(service, &observed.resolved_spec)
                .await?
                .is_some();
        Ok((!repeats).then_some(refusal))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl LocalMachine {
    pub async fn ensure_full_access(
        &self,
        want: ContainerWant,
    ) -> Result<ployz_core::EnsuredContainer, Error> {
        let admitted = self.admit_spec(&want, None, &[], Admit::Record).await?;
        self.ensure_container(want, admitted).await
    }
}

/// Whether any of `versions` is a forget a key trusted here signed.
fn asks_to_forget(versions: &[Signed<ServiceVersion>], trusted: &TrustedKeys) -> bool {
    versions
        .iter()
        .any(|version| version::claims_forget(version, trusted))
}

fn creation(new: &NewContainer) -> Creation<'_> {
    Creation {
        service: &new.slot.service,
        kind: new.slot.kind,
        spec: &new.resolved_spec,
    }
}

pub(super) fn refusal_text(refusal: &AuthorityRefusal) -> String {
    let text = match refusal {
        AuthorityRefusal::Mismatch { field } => match field.deploy_refusal() {
            Some(text) => text,
            None => return format!("This server can't check the deploy's approval: {refusal}."),
        },
        AuthorityRefusal::NeedsSignature => {
            "Nothing signed this deploy, so this server won't run it. Deploy from the dashboard, run ployz deploy on an approved device, or push under an automatic deploy rule."
        }
        AuthorityRefusal::Unsigned { .. } => {
            "This server runs only deploys an approved device signed."
        }
        AuthorityRefusal::Overspent => {
            "This deploy carries more signatures than a server checks at once. Deploy again."
        }
        AuthorityRefusal::Forgotten { floor } => {
            return format!(
                "This version was approved before {}, when this service's older versions were forgotten. Deploy a version signed since.",
                floor.utc()
            );
        }
        AuthorityRefusal::Expired => "This approval expired. Deploy again.",
        AuthorityRefusal::RetiredBuilder { .. } => {
            "This automatic deploy rule pins a builder Ployz no longer trusts. Your next deploy signs a new rule."
        }
        // A CI or agent key is a key too, and a removed one is unknown here by kind.
        AuthorityRefusal::UnknownKey { .. } => {
            "This server doesn't trust the key that approved this deploy."
        }
        AuthorityRefusal::UnknownPasskey => {
            "This server doesn't trust the passkey that approved this deploy."
        }
        AuthorityRefusal::OutOfScope { code, kind, what } => {
            return format!(
                "The {kind} key {code} that approved this deploy may not approve {what} here."
            );
        }
        AuthorityRefusal::Unscoped { code } => {
            return format!(
                "The CI key {code} that approved this deploy names no environment, so this server runs nothing it signs. Make a new key with ployz key add --ci --env, put its PLOYZ_KEY in CI, then remove this one with ployz key rm {code}."
            );
        }
        AuthorityRefusal::VolumeNotGranted {
            code,
            kind,
            named: Some(named),
            ..
        } => {
            return format!(
                "The {kind} key {code} that approved this deploy may not mount {}'s volume {}. To let it, a person runs {}.",
                named.service,
                named.volume,
                named.scope_line(*code)
            );
        }
        AuthorityRefusal::VolumeNotGranted {
            code, kind, volume, ..
        } => {
            return format!(
                "The {kind} key {code} that approved this deploy may not mount volume {volume}. To let it, a person runs ployz key scope {code} --add-volume SERVICE/VOLUME."
            );
        }
        AuthorityRefusal::Malformed { .. }
        | AuthorityRefusal::BadSignature { .. }
        | AuthorityRefusal::NoClusterIdentity
        | AuthorityRefusal::ProofReplayed => {
            return format!("This server can't check the deploy's approval: {refusal}.");
        }
    };
    text.to_owned()
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;
