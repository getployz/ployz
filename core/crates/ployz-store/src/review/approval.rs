//! Approval: what a review destroys, as Destructive Effects, and the gate that
//! refuses until a human approved exactly that set. Cloud says whether a human must
//! approve; the Store never takes the caller's word for it.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{SavedEnvironmentIntent, SavedServiceIntent, SavedVolumeIntent};
use ployz_core::{MachineName, Namespace, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::error;
use crate::followup::FollowUp;
use crate::id::{ApprovalDigest, DeploymentId, EnvironmentId, Hostname, VolumeName};
use crate::review::{ApprovalRequired, ApprovalSubject, DiffView, Head, Review, Shipping};
use crate::scope::{Environment, EnvironmentSummary};
use crate::storage::Tx;
use crate::{Actor, Approval, Asks, Permission, RunningObservation, Trusted};

/// One thing a publication destroys, by the node it changes and the row.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
pub struct DestructiveEffect {
    pub kind: DestructiveKind,
    /// What a human calls the thing destroyed: the Service, the Volume, or the
    /// domain's hostname.
    #[serde(default)]
    #[ts(as = "Option<String>", optional)]
    pub name: String,
    /// The node's ID: a Service's, or a Volume's resource ID.
    pub node: String,
    /// The row it changes, as `diff` shows it.
    pub path: String,
    /// A detach that moves the Service onto a Volume restored from the detached
    /// one: the writes it leaves behind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lost_after: Option<LostAfter>,
}

/// What a restore leaves behind: the source's writes after `at` are not in
/// `restored`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
pub struct LostAfter {
    /// The restore point's time, in Unix seconds.
    #[ts(type = "number")]
    pub at: u64,
    /// The restored Volume's name.
    pub restored: String,
}

/// What a Destructive Effect destroys.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DestructiveKind {
    /// A deployed Service is removed.
    RemovesService,
    /// A deployed Volume is deleted, with its data.
    DeletesVolume,
    /// A deployed Service stops mounting a Volume.
    DetachesVolume,
    /// A deployed Service stops serving a domain.
    RemovesDomain,
    /// A Server leaves the cluster.
    RemovesServer,
    /// A member leaves the Organization, with their tokens and their devices' access.
    RemovesMember,
    /// A member's role in the Organization changes.
    ChangesRole,
    /// A pending invite's link stops working.
    RevokesInvite,
    /// A running Service's containers stop until started again.
    StopsService,
    /// A running Service's containers restart, dropping requests in flight.
    RestartsService,
    /// A Protected Environment can be removed, and anyone who can stage can change its source.
    UnprotectsEnvironment,
    /// An Organization is deleted, with its tokens, settings and Servers' pairing.
    RemovesOrganization,
    /// A Volume goes back to a snapshot, and the writes after it are lost.
    RestoresVolume,
}

impl DestructiveKind {
    /// What this kind does, in the third person, before the name it acts on.
    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::RemovesService => "removes service",
            Self::DeletesVolume => "deletes volume data",
            Self::DetachesVolume => "detaches volume",
            Self::RemovesDomain => "removes domain",
            Self::RemovesServer => "removes server",
            Self::RemovesMember => "removes member",
            Self::ChangesRole => "changes role",
            Self::RevokesInvite => "revokes invite",
            Self::StopsService => "stops service",
            Self::RestartsService => "restarts service",
            Self::UnprotectsEnvironment => "unprotects environment",
            Self::RemovesOrganization => "removes organization",
            Self::RestoresVolume => "restores volume",
        }
    }
}

impl DestructiveEffect {
    pub(crate) fn describe(&self) -> String {
        let name = &self.name;
        match self.kind {
            DestructiveKind::RemovesService => format!("remove Service {name}"),
            DestructiveKind::DeletesVolume => format!("delete Volume {name}"),
            DestructiveKind::DetachesVolume => match self.path.split_once(".mounts.") {
                Some((service, _)) => format!("detach Volume {name} from {service}"),
                None => format!("detach Volume {name}"),
            },
            DestructiveKind::RemovesDomain => format!("remove domain {name}"),
            DestructiveKind::RemovesServer => format!("remove Server {name}"),
            DestructiveKind::RemovesMember => format!("remove member {name}"),
            DestructiveKind::ChangesRole => format!("change the role of {name}"),
            DestructiveKind::RevokesInvite => format!("revoke the invite for {name}"),
            DestructiveKind::StopsService => format!("stop Service {name}"),
            DestructiveKind::RestartsService => format!("restart Service {name}"),
            DestructiveKind::UnprotectsEnvironment => format!("unprotect Environment {name}"),
            DestructiveKind::RemovesOrganization => format!("remove Organization {name}"),
            DestructiveKind::RestoresVolume => format!("restore Volume {name}"),
        }
    }
}

/// What runs, or will once the Deployments in flight apply: Applied State plus each
/// node, route, generated domain and mount one of them puts in place, newest first.
/// Applied State names what it holds; a Volume no Service mounts comes in only with
/// Applied State, since a Deploy creates storage only with a mount.
pub(crate) fn deployed(head: &Head) -> SavedEnvironmentIntent {
    let mut deployed = head.applied.clone();
    for target in &head.in_flight {
        let mounted = target.volumes.iter().filter(|volume| {
            target.services.iter().any(|service| {
                service
                    .volume_attachments
                    .iter()
                    .any(|mount| mount.volume_resource_id == volume.resource_id)
            })
        });
        add_missing(&mut deployed.volumes, mounted, |volume| &volume.resource_id);
        put_in_place(&mut deployed, &target.services);
    }
    add_missing(&mut deployed.services, &head.may_run, |service| &service.id);
    deployed
}

/// What the Servers may hold: [`deployed`], plus each route, generated domain and
/// mount that any Deployment whose outcome is unknown may have put in place on a
/// Service Applied State already holds.
pub(crate) fn may_hold(head: &Head) -> SavedEnvironmentIntent {
    let mut held = deployed(head);
    put_in_place(&mut held, &head.may_run);
    held
}

/// Add each of `services` to `deployed`, or to the one it holds, each route,
/// generated domain and mount it lacks.
fn put_in_place(deployed: &mut SavedEnvironmentIntent, services: &[SavedServiceIntent]) {
    for service in services {
        let Some(running) = deployed
            .services
            .iter_mut()
            .find(|running| running.id == service.id)
        else {
            deployed.services.push(service.clone());
            continue;
        };
        let (into, from) = (&mut running.config, &service.config);
        add_missing(&mut into.routes, &from.routes, |route| &route.hostname);
        add_missing(
            &mut into.managed_hostnames,
            &from.managed_hostnames,
            |managed| &managed.prefix,
        );
        add_missing(
            &mut running.volume_attachments,
            &service.volume_attachments,
            |attachment| &attachment.volume_resource_id,
        );
    }
}

fn add_missing<'a, T: Clone + 'a, K: PartialEq + ?Sized>(
    into: &mut Vec<T>,
    from: impl IntoIterator<Item = &'a T>,
    key: impl Fn(&T) -> &K,
) {
    for item in from {
        if into.iter().all(|held| key(held) != key(item)) {
            into.push(item.clone());
        }
    }
}

/// The Volumes Service `id` mounts in `running` that `target` keeps, by identity,
/// and the Service no longer mounts there, removed or not.
pub(crate) fn detached<'a>(
    running: &'a SavedEnvironmentIntent,
    target: &'a SavedEnvironmentIntent,
    id: &'a str,
) -> impl Iterator<Item = &'a SavedVolumeIntent> {
    let mounts = move |intent: &'a SavedEnvironmentIntent| {
        intent
            .services
            .iter()
            .filter(move |service| service.id == id)
            .flat_map(|service| &service.volume_attachments)
    };
    mounts(running)
        .filter(move |mount| {
            mounts(target).all(|kept| kept.volume_resource_id != mount.volume_resource_id)
        })
        .filter_map(move |mount| target.volume_of(mount))
}

/// What publishing `target` destroys of what is `running` in `environment`, whose
/// `head` it reads the Cluster Domains of generated domains from.
pub(crate) fn effects_of(
    tx: &mut dyn Tx,
    (environment, head): (&EnvironmentId, &Head),
    (running, target): (&SavedEnvironmentIntent, &SavedEnvironmentIntent),
) -> Result<BTreeSet<DestructiveEffect>, RpcError> {
    let cluster_domains = if crate::domain::has_generated(running) {
        crate::deployment::cluster_domains(tx, environment, head)?
    } else {
        BTreeMap::new()
    };
    Ok(destructive_effects(running, target, &cluster_domains))
}

/// What publishing `target` destroys of what is `running`, naming each generated domain
/// under its Cluster Domain in `cluster_domains`, by node ID and prefix.
fn destructive_effects(
    running: &SavedEnvironmentIntent,
    target: &SavedEnvironmentIntent,
    cluster_domains: &BTreeMap<(String, String), Hostname>,
) -> BTreeSet<DestructiveEffect> {
    let mut effects = BTreeSet::new();
    for volume in &running.volumes {
        if target
            .volumes
            .iter()
            .all(|kept| kept.resource_id != volume.resource_id)
        {
            effects.insert(DestructiveEffect {
                kind: DestructiveKind::DeletesVolume,
                name: volume.name.clone(),
                node: volume.resource_id.clone(),
                path: format!("volumes.{}", volume.name),
                lost_after: None,
            });
        }
    }
    for deployed in &running.services {
        let effect = |kind, name: &str, path: String| DestructiveEffect {
            kind,
            name: name.to_owned(),
            node: deployed.id.clone(),
            path,
            lost_after: None,
        };
        let Some(service) = target
            .services
            .iter()
            .find(|service| service.id == deployed.id)
        else {
            let slug = &deployed.slug;
            effects.insert(effect(DestructiveKind::RemovesService, slug, slug.clone()));
            continue;
        };
        let slug = &service.slug;
        for volume in detached(running, target, &deployed.id) {
            let path = format!("{slug}.mounts.{}", volume.name);
            effects.insert(DestructiveEffect {
                lost_after: lost_after(running, target, service, &volume.resource_id),
                ..effect(DestructiveKind::DetachesVolume, &volume.name, path)
            });
        }
        let config = &service.config;
        for route in &deployed.config.routes {
            if config
                .routes
                .iter()
                .all(|kept| kept.hostname != route.hostname)
            {
                let path = format!("{slug}.routes.{}", route.id);
                effects.insert(effect(
                    DestructiveKind::RemovesDomain,
                    &route.hostname,
                    path,
                ));
            }
        }
        for managed in &deployed.config.managed_hostnames {
            if config
                .managed_hostnames
                .iter()
                .all(|kept| kept.prefix != managed.prefix)
            {
                let prefix = &managed.prefix;
                let hostname = cluster_domains
                    .get(&(deployed.id.clone(), prefix.clone()))
                    .map_or_else(
                        || prefix.clone(),
                        |cluster| crate::domain::generated_hostname(prefix, cluster),
                    );
                let path = format!("{slug}.managedHostnames");
                effects.insert(effect(DestructiveKind::RemovesDomain, &hostname, path));
            }
        }
    }
    effects
}

/// What `service` loses by leaving Volume `source` for a Volume this publication
/// restores from it.
fn lost_after(
    running: &SavedEnvironmentIntent,
    target: &SavedEnvironmentIntent,
    service: &SavedServiceIntent,
    source: &str,
) -> Option<LostAfter> {
    target.volumes.iter().find_map(|restored| {
        let from = restored
            .restored_from
            .as_ref()
            .filter(|from| from.moved.is_none())?;
        let new = running
            .volumes
            .iter()
            .all(|held| held.resource_id != restored.resource_id);
        let mounts = service
            .volume_attachments
            .iter()
            .any(|mount| mount.volume_resource_id == restored.resource_id);
        (from.volume == source && new && mounts).then(|| LostAfter {
            at: from.at,
            restored: restored.name.clone(),
        })
    })
}

/// The digest a human approves for `command` (as Cloud names it: `publish`, `admit`,
/// `retry`, `shut_down`, `remove`, `sync` or `take`) into `environment`.
pub(crate) fn approval_digest(
    who: &Actor,
    command: &str,
    environment: &EnvironmentId,
    version: &str,
    effects: &BTreeSet<DestructiveEffect>,
) -> ApprovalDigest {
    ApprovalDigest::bind(version, &bound(who, command, environment, effects))
}

/// What every approval binds: who asks, the command it runs, where, and what it destroys.
fn bound(
    who: &Actor,
    command: &str,
    environment: &EnvironmentId,
    effects: &BTreeSet<DestructiveEffect>,
) -> serde_json::Value {
    json!({
        "organization": who.organization,
        "command": command,
        "environment": environment,
        "effects": effects,
    })
}

impl ApprovalDigest {
    /// The approval of `version` over `bound`: what a human sees and signs for.
    pub(crate) fn bind(version: &str, bound: &serde_json::Value) -> Self {
        let digest = crate::digest::short_digest(&bound.to_string());
        Self::parse(format!("{version}:{digest}"))
            .expect("a version and a short digest form an approval")
    }
}

/// What a write into one Environment must clear. Cloud says who asks; in a Protected
/// Environment a caller without `environments:protect`, nor a token of someone who
/// can protect, asks for every write that ships, and Cloud's word that nothing is
/// required does not exempt it. Cloud's own
/// writes name no caller, so they never ask here.
///
/// A protector's token is [`Protection::Exempt`] rather than unasked everywhere: its
/// grant still decides what it may destroy, and a retry, which may replay what someone
/// else destroyed, still asks unless it destroys nothing.
pub(crate) struct Gate<'a> {
    trusted: &'a Trusted,
    protection: Protection,
}

/// What an Environment's protection asks of one caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Protection {
    /// It asks nothing: the Environment isn't Protected, or the caller may protect it.
    Unasked,
    /// Every write that ships asks an admin.
    Asks,
    /// A protector's token: nothing asks, but its grant decides what it may destroy.
    Exempt,
    /// A protector's retry: it asks, unless it destroys nothing, which passes as its
    /// plain Deploy does.
    AsksUnlessHarmless,
}

impl Protection {
    const fn asks(self) -> bool {
        matches!(self, Self::Asks | Self::AsksUnlessHarmless)
    }
}

impl<'a> Gate<'a> {
    pub(crate) fn new(
        tx: &mut dyn Tx,
        environment: &EnvironmentId,
        trusted: &'a Trusted,
    ) -> Result<Self, RpcError> {
        let asks = trusted
            .permissions
            .as_ref()
            .is_some_and(|held| !held.contains(&Permission::EnvironmentsProtect))
            && crate::scope::protected(tx, environment)?;
        // An agent asks on every deploy anyway; its ask stays Protected, so only an
        // admin answers it.
        let protector = trusted.protector && trusted.asks != Asks::EveryDeploy;
        let protection = match (asks, protector) {
            (false, _) => Protection::Unasked,
            (true, false) => Protection::Asks,
            (true, true) => Protection::Exempt,
        };
        Ok(Self {
            trusted,
            protection,
        })
    }

    /// Whether the Environment's protection asks this caller.
    pub(crate) const fn protected(&self) -> bool {
        self.protection.asks()
    }

    /// The gate a Deploy's retry passes: a protector's token asks there too, unless
    /// its retry destroys nothing.
    pub(crate) const fn retrying(self) -> Self {
        let protection = match self.protection {
            Protection::Unasked => Protection::Unasked,
            Protection::Exempt => Protection::AsksUnlessHarmless,
            Protection::Asks | Protection::AsksUnlessHarmless => Protection::Asks,
        };
        Self { protection, ..self }
    }

    /// Whether this is a member's CLI write that a Protected Environment asks of an
    /// owner or admin.
    fn asks_cli_member(&self) -> bool {
        self.protection == Protection::Asks && self.trusted.from_cli
    }

    /// Whether the caller carried a person's yes: then no shortcut lets the write
    /// through unasked, and the yes passes only if it matches the plan as it stands.
    pub(crate) const fn carried(&self) -> bool {
        self.trusted.approval.carried()
    }

    /// Whether a retry asks a human at all.
    pub(crate) fn asks_retry(&self) -> bool {
        self.protected()
            || (self.trusted.asks == Asks::EveryDeploy
                && self.trusted.approval != Approval::NotRequired)
    }

    /// Refuse unless Cloud approved `bound` at `diff`'s version; a Protected ask binds
    /// that too, so an approval given before protection doesn't carry over.
    fn require(
        &self,
        bound: serde_json::Value,
        message: String,
        review: (&BTreeSet<DestructiveEffect>, &DiffView),
    ) -> Result<(), RpcError> {
        self.ask(bound, message, review).map_err(Asking::refusal)
    }

    /// [`Self::require`], before it is made a refusal.
    fn ask<'d>(
        &self,
        mut bound: serde_json::Value,
        message: String,
        (effects, diff): (&BTreeSet<DestructiveEffect>, &'d DiffView),
    ) -> Result<(), Asking<'d>> {
        if self.protected()
            && let Some(bound) = bound.as_object_mut()
        {
            bound.insert("protected".to_owned(), json!(true));
        }
        let digest = ApprovalDigest::bind(&diff.version, &bound);
        match &self.trusted.approval {
            Approval::NotRequired if !self.protected() => Ok(()),
            // A member's own yes over the CLI never answers what a Protected
            // Environment asks of an owner or admin; only the proposal decision does.
            Approval::Approved(approved) if *approved == digest && !self.asks_cli_member() => {
                Ok(())
            }
            Approval::NotRequired | Approval::Required | Approval::Approved(_) => Err(Asking {
                message,
                required: Box::new(ApprovalRequired {
                    id: None,
                    digest: digest.to_string(),
                    effects: effects.iter().cloned().collect(),
                    subject: ApprovalSubject::Diff(diff),
                    organization: None,
                    protected: self.protected().then_some(json!(true)),
                    prunes: false,
                    dropped: Vec::new(),
                    redeploy: None,
                    services: Vec::new(),
                }),
            }),
        }
    }

    fn message(&self, diff: &DiffView, what: &str, otherwise: impl FnOnce() -> String) -> String {
        if self.protected() {
            let name = &diff.environment.name;
            format!("{name} is Protected; an admin must approve this {what}.")
        } else {
            otherwise()
        }
    }
}

/// Refuse a caller who can't destroy `effects`, naming what `what` destroys and who
/// can `then` instead: in a Protected Environment an owner or admin, elsewhere any
/// member.
fn refuse_destroying(
    gate: &Gate<'_>,
    effects: &BTreeSet<DestructiveEffect>,
    what: &str,
    then: &str,
) -> Result<(), RpcError> {
    let destroy = Permission::ChangesDestroy;
    if effects.is_empty() || gate.trusted.holds(destroy) {
        return Ok(());
    }
    let destroys = effects
        .iter()
        .map(DestructiveEffect::describe)
        .collect::<Vec<_>>()
        .join(", ");
    let who = match gate.protection {
        Protection::Unasked => "a member, owner or admin",
        Protection::Asks | Protection::Exempt | Protection::AsksUnlessHarmless => {
            "an owner or admin"
        }
    };
    Err(error::forbidden(
        format!("Needs {destroy}: {what} would {destroys}. Have {who} {then}."),
        json!({ "permission": destroy }),
    ))
}

/// Refuse shipping `target` while it destroys something, unless no approval is
/// required or Cloud holds a human's approval of exactly this version and set.
/// Publishing already-Saved State asks nothing: the Publish that saved it did. Under
/// [`Asks::EveryDeploy`], or into a Protected Environment for a caller who asks
/// there, every Deploy and Publish asks, even one that destroys nothing or ships
/// already-Saved State, and a Deploy's approval covers only the Services and upload
/// it deploys.
///
/// # Errors
/// `approval_required`, naming the effects, the `version:digest` to approve and the
/// fresh `diff`, and `protected` when the Environment's protection asked.
pub(crate) fn approve(
    who: &Actor,
    review: &Review,
    (target, shipping, pruning): (&SavedEnvironmentIntent, Shipping<'_>, &Pruning),
    gate: &Gate<'_>,
) -> Result<(), RpcError> {
    let diff = &review.view;
    let environment = &diff.environment.id;
    let pruned = pruning.removes();
    let effects: &BTreeSet<DestructiveEffect> = &diff.effects.union(&pruned).cloned().collect();
    let resaves = review
        .saved
        .as_ref()
        .is_some_and(|saved| saved.intent == *target);
    let asks = match shipping {
        Shipping::Publish if gate.protected() && !resaves => Asks::EveryDeploy,
        Shipping::Deploy { .. } if gate.protected() => Asks::EveryDeploy,
        Shipping::Publish => Asks::Destroys,
        Shipping::Deploy { .. } => gate.trusted.asks,
    };
    let (what, then) = match shipping {
        Shipping::Publish => ("this publish", "publish it"),
        Shipping::Deploy { .. } => ("this deploy", "deploy it"),
    };
    if gate.protection == Protection::Exempt {
        refuse_destroying(gate, effects, what, then)?;
    }
    // A prune's removals, named or not, are new to every Deploy, even one that resaves.
    if asks == Asks::Destroys
        && !gate.carried()
        && (diff.effects.is_empty() || resaves)
        && pruned.is_empty()
        && !pruning.unseen()
    {
        return Ok(());
    }
    refuse_destroying(gate, effects, what, then)?;
    let command = match shipping {
        Shipping::Publish => "publish",
        Shipping::Deploy { .. } => "admit",
    };
    let mut bound = bound(who, command, environment, effects);
    if let Shipping::Deploy { services, upload } = shipping
        && let Some(bound) = bound.as_object_mut()
    {
        let services = services.iter().collect::<BTreeSet<_>>();
        bound.insert("services".to_owned(), json!(services));
        bound.insert("upload".to_owned(), json!(upload));
        if *pruning != Pruning::Off {
            bound.insert("prunes".to_owned(), json!(true));
        }
        // An approval of a prune every Server answered for doesn't cover one they didn't.
        if pruning.unseen() {
            bound.insert("unseen".to_owned(), json!(true));
        }
    }
    let message = gate.message(diff, "deploy", || {
        if effects.is_empty() {
            "A human must approve this deploy first.".to_owned()
        } else {
            let asked = effects
                .iter()
                .map(DestructiveEffect::describe)
                .collect::<Vec<_>>()
                .join(", ");
            format!("A human must approve this first: {asked}")
        }
    });
    gate.ask(bound, message, (effects, diff))
        .map_err(|asking| pruning.unnamed(asking).refusal())
}

/// A refusal to write until a human approves: what the card says and the details it carries.
struct Asking<'d> {
    message: String,
    required: Box<ApprovalRequired<&'d DiffView>>,
}

impl Asking<'_> {
    fn refusal(self) -> RpcError {
        error::approval_required(self.message, &self.required)
    }
}

/// What a full Deploy's prune removes besides what its Environment dropped: each
/// Service running in its Namespace that the Environment doesn't hold, as Cloud saw
/// the Servers just before admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Pruning {
    /// It keeps every other Service, or deploys named ones.
    Off,
    /// It removes each of `removes`, by runtime name. `unseen` when Cloud couldn't
    /// ask every Server that should answer, so it may remove others nothing names;
    /// `dropped`, those of them that didn't answer because large packets to them are
    /// dropped.
    On {
        removes: BTreeSet<DestructiveEffect>,
        unseen: bool,
        dropped: Vec<MachineName>,
    },
}

impl Pruning {
    /// What a pruning Deploy into `namespace` removes by `running`: each Service
    /// there whose runtime name isn't `held`.
    pub(crate) fn of<'a>(
        running: Option<&RunningObservation>,
        namespace: &Namespace,
        held: impl IntoIterator<Item = &'a ServiceName>,
    ) -> Self {
        let Some(running) = running.filter(|running| running.failure.is_none()) else {
            return Self::On {
                removes: BTreeSet::new(),
                unseen: true,
                dropped: Vec::new(),
            };
        };
        let held: BTreeSet<&ServiceName> = held.into_iter().collect();
        let removes = running
            .services
            .iter()
            .filter(|service| service.namespace == *namespace && !held.contains(&service.name))
            .map(|service| DestructiveEffect {
                kind: DestructiveKind::RemovesService,
                name: service.name.to_string(),
                node: format!("{}/{}", service.namespace, service.name),
                path: service.name.to_string(),
                lost_after: None,
            })
            .collect();
        Self::On {
            removes,
            unseen: !running.unanswered.is_empty(),
            dropped: running.dropped.clone(),
        }
    }

    /// Each Service it names that it removes.
    pub(crate) fn removes(&self) -> BTreeSet<DestructiveEffect> {
        match self {
            Self::Off => BTreeSet::new(),
            Self::On { removes, .. } => removes.clone(),
        }
    }

    pub(crate) fn grant(
        &self,
        running: Option<&RunningObservation>,
    ) -> Option<crate::deployment::PruneGrant> {
        let Self::On { removes, .. } = self else {
            return None;
        };
        Some(match running {
            Some(_) => crate::deployment::PruneGrant::Names(
                removes
                    .iter()
                    .filter_map(|effect| ServiceName::parse(&effect.name).ok())
                    .collect(),
            ),
            None => crate::deployment::PruneGrant::Unbound,
        })
    }

    /// Whether it may remove a Service nothing names.
    pub(crate) const fn unseen(&self) -> bool {
        matches!(self, Self::On { unseen: true, .. })
    }

    /// `asking` saying, when it may remove a Service nothing names, that the Deploy
    /// prunes, and which Servers didn't answer because large packets to them are
    /// dropped: the card then says so. Neither is bound into the digest.
    fn unnamed<'d>(&self, mut asking: Asking<'d>) -> Asking<'d> {
        if let Self::On {
            unseen: true,
            dropped,
            ..
        } = self
        {
            asking.required.prunes = true;
            asking.required.dropped = dropped.iter().map(ToString::to_string).collect();
        }
        asking
    }

    /// Refuse a caller who can't destroy a prune that removes a Service, or might.
    /// `redeploy` is the number of the Deployment a redeploy ships again, which
    /// takes no `--no-prune`.
    pub(crate) fn admit(&self, trusted: &Trusted, redeploy: Option<u64>) -> Result<(), RpcError> {
        let destroy = Permission::ChangesDestroy;
        let Self::On {
            removes,
            unseen,
            dropped,
        } = self
        else {
            return Ok(());
        };
        if trusted.holds(destroy) || (removes.is_empty() && !unseen) {
            return Ok(());
        }
        let names = removes
            .iter()
            .map(|effect| effect.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let what = match redeploy {
            Some(_) => "redeploy",
            None => "deploy",
        };
        let why = match dropped.is_empty() {
            true => String::new(),
            false => format!(" ({})", dropped_sentence(dropped)),
        };
        let removes = match (names.is_empty(), unseen) {
            (false, false) => {
                format!(
                    "this {what} removes {names}, running in this environment but not part of it"
                )
            }
            (false, true) => format!(
                "this {what} removes {names}, running in this environment but not part of it, \
                 and Ployz couldn't check every server for others{why}"
            ),
            (true, _) => format!(
                "Ployz couldn't check every server{why} for services running in this \
                 environment but not part of it, which this {what} removes"
            ),
        };
        let Some(number) = redeploy else {
            return Err(error::forbidden(
                format!("Needs {destroy}: {removes}. Deploy with --no-prune to keep them."),
                FollowUp::Deploy { no_prune: true }.within(json!({ "permission": destroy })),
            ));
        };
        // A redeploy ships what its Deployment froze, prune and all: only waiting
        // until every Server answers, or someone who can destroy, gets it through.
        let way_out = match names.is_empty() {
            true => format!(
                "Redeploy #{number} once every server answers, or have an owner or admin \
                 redeploy it"
            ),
            false => format!("Have an owner or admin redeploy #{number}"),
        };
        Err(error::forbidden(
            format!("Needs {destroy}: {removes}. {way_out}."),
            json!({ "permission": destroy }),
        ))
    }
}

/// Why the Servers in `dropped` didn't answer.
fn dropped_sentence(dropped: &[MachineName]) -> String {
    let names = dropped
        .iter()
        .map(MachineName::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    format!("large packets to {names} are dropped on the mesh path")
}

/// Refuse taking an Environment off the Servers for `taking_off` (a shutdown, or the
/// retry of a removal) while that destroys `effects`, unless
/// no approval is required or Cloud holds a human's approval of exactly this. Into a
/// Protected Environment, a caller who asks there asks even when Cloud requires
/// nothing, as a Deploy does; an agent asks even when nothing is left to take off,
/// as its every retry does, and so does a carried yes, which must match. When no
/// Server is left and the Store only `forgets` what ran, the approval binds that too.
///
/// # Errors
/// `approval_required`, naming the effects, the `version:digest` to approve and the
/// fresh `diff`, and `protected` when the Environment's protection asked.
pub(crate) fn approve_shut_down(
    who: &Actor,
    (taking_off, forgets): (TakingOff<'_>, bool),
    review: &Review,
    effects: &BTreeSet<DestructiveEffect>,
    gate: &Gate<'_>,
) -> Result<(), RpcError> {
    if effects.is_empty() && !gate.asks_retry() && !gate.carried() {
        return Ok(());
    }
    let what = match taking_off {
        TakingOff::ShutDown => "this shutdown",
        TakingOff::Retry(_) => "retrying this removal",
    };
    refuse_destroying(gate, effects, what, "run it")?;
    let diff = &review.view;
    let message = gate.message(diff, "shutdown", || {
        if effects.is_empty() {
            return format!("A human must approve {what} first.");
        }
        let asked = effects
            .iter()
            .map(DestructiveEffect::describe)
            .collect::<Vec<_>>()
            .join(", ");
        format!("A human must approve this first: {asked}")
    });
    let message = match forgets {
        true => format!("No Server is left, so this only forgets what ran. {message}"),
        false => message,
    };
    let mut bound = bound(who, taking_off.command(), &diff.environment.id, effects);
    if let (TakingOff::Retry(source), Some(bound)) = (taking_off, bound.as_object_mut()) {
        bound.insert("retry".to_owned(), json!(source));
    }
    // A yes to taking Services off doesn't cover forgetting them once every Server left.
    if forgets && let Some(bound) = bound.as_object_mut() {
        bound.insert("forgets".to_owned(), json!(true));
    }
    gate.require(bound, message, (effects, diff))
}

/// What takes an Environment off the Servers, as its approval binds it.
#[derive(Clone, Copy)]
pub(crate) enum TakingOff<'a> {
    ShutDown,
    /// The retry of removal `source`, which one approval admits alone.
    Retry(&'a DeploymentId),
}

impl TakingOff<'_> {
    const fn command(self) -> &'static str {
        match self {
            Self::ShutDown => "shut_down",
            Self::Retry(_) => "retry",
        }
    }
}

/// Refuse cancelling Deployment `deployment`, which someone else admitted, into an
/// Environment that is Protected for the caller, unless Cloud holds an admin's
/// approval of exactly this cancel: it stops what they shipped partway. A carried
/// yes must match even where nothing asks. The caller holds the Environment's lock.
///
/// # Errors
/// `approval_required`, naming the `version:digest` to approve, the fresh `diff`
/// and `protected`.
pub(crate) fn approve_cancel(
    tx: &mut dyn Tx,
    who: &Actor,
    deployment: &crate::DeploymentSummary,
    trusted: &Trusted,
) -> Result<(), RpcError> {
    let gate = Gate::new(tx, &deployment.environment_id, trusted)?;
    if !gate.protected() && !gate.carried() {
        return Ok(());
    }
    let environment = crate::scope::load_by_id(tx, &deployment.environment_id)?;
    let review = super::review(tx, &environment)?;
    let effects = BTreeSet::new();
    let mut bound = bound(who, "cancel", &deployment.environment_id, &effects);
    if let Some(bound) = bound.as_object_mut() {
        bound.insert("deployment".to_owned(), json!(deployment.id));
    }
    let message = gate.message(&review.view, "cancel", || {
        "A human must approve this cancel first.".to_owned()
    });
    gate.require(bound, message, (&effects, &review.view))
}

pub(crate) fn approve_latest(
    tx: &mut dyn Tx,
    who: &Actor,
    (environment, services): (&crate::scope::Environment, &[ServiceName]),
    trusted: &Trusted,
) -> Result<(), RpcError> {
    let gate = Gate::new(tx, &environment.summary.id, trusted)?;
    if !gate.asks_retry() && !gate.carried() {
        return Ok(());
    }
    let review = super::review(tx, environment)?;
    let effects = BTreeSet::new();
    let mut bound = bound(who, "latest", &environment.summary.id, &effects);
    if let Some(bound) = bound.as_object_mut() {
        bound.insert(
            "services".to_owned(),
            json!(services.iter().collect::<BTreeSet<_>>()),
        );
    }
    let mut diff = review.view;
    diff.effects.clear();
    diff.changes.clear();
    diff.region = None;
    diff.total_count = 0;
    let message = gate.message(&diff, "deploy", || {
        "A human must approve this deploy first.".to_owned()
    });
    gate.ask(bound, message, (&effects, &diff))
        .map_err(|mut asking| {
            asking.required.services = services.iter().map(ToString::to_string).collect();
            asking.refusal()
        })
}

/// Refuse retrying Deployment `source` unless Cloud holds a human's approval of this
/// retry, when [`Gate::asks_retry`] or when it takes a deployed Service or a Volume
/// off. `review` is taken before the retry queues, so its version moves once it
/// does: one approval admits one retry. The approval binds the Deployments a
/// rollback undoes, the Services it retires, the Volumes it removes and the losses
/// the caller accepted, and says so.
///
/// # Errors
/// `approval_required`, naming the `version:digest` to approve, the `diff` and the
/// `redeploy`: its Deployment's number and what it rolls back.
pub(crate) fn approve_retry(
    who: &Actor,
    review: &Review,
    (retry, rollback, pruning): (&crate::Retry, &crate::deployment::Rollback, &Pruning),
    gate: &Gate<'_>,
) -> Result<(), RpcError> {
    // The Volumes a rollback removes and the deployed Services it retires, as a
    // Deploy's card shows them.
    let deployed = self::deployed(&review.head);
    let retired = deployed
        .services
        .iter()
        .filter(|service| {
            rollback.retires.iter().any(|id| id.as_str() == service.id)
                || (!rollback.rolls_back.is_empty()
                    && rollback
                        .ships
                        .as_ref()
                        .is_some_and(|ships| ships.iter().all(|id| id.as_str() != service.id)))
        })
        .map(|service| DestructiveEffect {
            kind: DestructiveKind::RemovesService,
            name: service.slug.clone(),
            node: service.id.clone(),
            path: service.slug.clone(),
            lost_after: None,
        });
    let effects: BTreeSet<DestructiveEffect> = rollback
        .removes
        .iter()
        .map(|loss| DestructiveEffect {
            kind: DestructiveKind::DeletesVolume,
            name: loss.volume.name.to_string(),
            node: loss.volume.id.to_string(),
            path: format!("volumes.{}", loss.volume.name),
            lost_after: None,
        })
        .chain(retired)
        .collect();
    // A redeploy of a pruning Deployment prunes again, what runs now.
    let effects: BTreeSet<DestructiveEffect> =
        effects.into_iter().chain(pruning.removes()).collect();
    // Beyond where every retry asks, a retry asks only when it takes something off.
    if !gate.asks_retry() && effects.is_empty() && !pruning.unseen() && !gate.carried() {
        return Ok(());
    }
    // A protector's retry that destroys nothing, nor replays anything its source's
    // review accepted destroying, passes as its plain Deploy does.
    if gate.protection == Protection::AsksUnlessHarmless
        && effects.is_empty()
        && !pruning.unseen()
        && rollback.rolls_back.is_empty()
        && !rollback.replays_destruction
        && retry.accept_volume_loss.is_empty()
        && !gate.carried()
    {
        return Ok(());
    }
    // Only a rollback destroys anything fresh here: a plain redeploy's effects are its
    // prune's, which `Pruning::admit` already refused a caller who can't destroy.
    refuse_destroying(
        gate,
        &effects,
        &format!("rolling back to #{}", rollback.number),
        &format!("redeploy #{}", rollback.number),
    )?;
    // Its card names what it replays too, which its source's review already let it
    // destroy: an approval binds what the card shows.
    let effects: BTreeSet<DestructiveEffect> = effects
        .into_iter()
        .chain(rollback.replays.iter().cloned())
        .collect();
    let accepted: BTreeSet<&VolumeName> = retry.accept_volume_loss.iter().collect();
    let bound = json!({
        "organization": who.organization,
        "command": "retry",
        "environment": review.view.environment.id,
        "retry": retry.deployment,
        "number": rollback.number,
        "rolls_back": rollback.rolls_back,
        "effects": effects,
        "accept_volume_loss": accepted,
        "prunes": *pruning != Pruning::Off,
        "unseen": pruning.unseen(),
    });
    // The retry ships its source's frozen state: none of the staged changes, and it
    // destroys only what its source's review or the caller's acceptance covered.
    let mut diff = review.view.clone();
    diff.effects.clear();
    diff.changes.clear();
    diff.region = None;
    diff.total_count = 0;
    let undoes = crate::deployment::numbered(&rollback.rolls_back);
    let held: Vec<&str> = rollback
        .removes
        .iter()
        .filter(|loss| !loss.deletes.is_empty())
        .map(|loss| loss.volume.name.as_str())
        .collect();
    let deletes = match held.as_slice() {
        [] => String::new(),
        names => format!(" and deletes the data of {}", names.join(", ")),
    };
    let message = gate.message(&diff, "deploy", || match &undoes {
        Some(undoes) => format!(
            "A human must approve rolling back to #{} first: it undoes {undoes}{deletes}.",
            rollback.number
        ),
        None => "A human must approve this redeploy first.".to_owned(),
    });
    gate.ask(bound, message, (&effects, &diff))
        .map_err(|asking| pruning.unnamed(asking).refusal())
        .map_err(|mut refused| {
            if let Some(details) = refused.details.as_object_mut() {
                details.insert(
                    "redeploy".to_owned(),
                    json!({ "deployment": rollback.number, "rolls_back": rollback.rolls_back }),
                );
            }
            refused
        })
}

/// What a Sync moves into an Environment: from which source, and the request's own
/// choices, which its approval covers.
#[derive(Clone, Copy)]
pub(crate) enum Moving<'a> {
    Sync(&'a EnvironmentSummary, &'a serde_json::Value),
}

/// A Sync into an Environment that is Protected for the caller, or that
/// carries a yes, read before it writes: the version Cloud's approval stays fresh against is the one the
/// refusal rolls back to.
pub(crate) struct MoveAsks<'a> {
    gate: Gate<'a>,
    version: String,
}

/// Whether a Sync into `into` asks, or weighs a carried yes, read before it
/// writes anything.
///
/// # Errors
/// When the caller's grant can't write `into`.
pub(crate) fn move_asks<'a>(
    tx: &mut dyn Tx,
    into: &Environment,
    trusted: &'a Trusted,
) -> Result<Option<MoveAsks<'a>>, RpcError> {
    let gate = Gate::new(tx, &into.summary.id, trusted)?;
    if !gate.protected() && !gate.carried() {
        return Ok(None);
    }
    trusted.writes(&into.summary.id)?;
    let version = crate::review::review(tx, into)?.view.version;
    Ok(Some(MoveAsks { gate, version }))
}

/// Refuse a Sync into `into`, once written, when [`move_asks`] said it
/// asks, unless Cloud holds a human's approval of exactly this move: its source at
/// its revision, the request's choices, and `into` at the version it held before.
/// The refusal rolls the write back and shows what the move staged.
///
/// # Errors
/// `approval_required`, naming the `version:digest` to approve and `into`'s `diff`.
pub(crate) fn approve_move(
    tx: &mut dyn Tx,
    who: &Actor,
    into: &Environment,
    asks: Option<MoveAsks<'_>>,
    moving: Moving<'_>,
) -> Result<(), RpcError> {
    let Some(MoveAsks { gate, version }) = asks else {
        return Ok(());
    };
    let (what, from, request) = match moving {
        Moving::Sync(from, request) => ("sync", from, request),
    };
    let bound = json!({
        "organization": who.organization,
        "command": what,
        "environment": into.summary.id,
        what: from.id,
        "from_revision": from.revision,
        "request": request,
    });
    let mut diff = crate::review::review(tx, into)?.view;
    diff.version = version;
    let message = gate.message(&diff, what, || {
        format!("A human must approve this {what} first.")
    });
    gate.require(bound, message, (&diff.effects, &diff))
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod approval_tests;
