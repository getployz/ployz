//! Land a [`Patch`] on the specs the Servers run, the one way every client does: the CLI
//! natively, the dashboard through WASM.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, Serializer};
use ts_rs::TS;

use super::{Edit, Field, Patch, ServiceChange};
use crate::authority::deploy::{content_addressed, pins_tag};
use crate::{
    BUILD_REPOSITORY_PREFIX, ContainerKind, ContainerObservation, CopyRotation, DeployIntent,
    DockerVolumeName, IngressHost, MachineId, Namespace, PlanOptions, PruneScope,
    RequestedServiceSpec, ResolvedServiceSpec, RuntimeView, ServiceAttempt, ServiceId, ServiceMode,
    ServiceName, ServiceRemovals, ServiceVolumeGraph, ServiceVolumeReference, SpecChange,
    compare_specs, explicit_ingress_hosts, pending_image,
};

/// What the Servers that answered run in one Namespace: each Service's distinct specs.
#[derive(Clone, Debug, Default)]
pub struct Base {
    services: BTreeMap<ServiceId, Installed>,
    /// The distinct specs a Service's stopped copies keep beside its running ones. No Patch
    /// lands on them, but the secrets in them still open.
    stopped: BTreeMap<ServiceId, Vec<ResolvedServiceSpec>>,
    /// The distinct specs a Service's replaced copies still run beside its newest version. No
    /// Patch lands on them, but what one of them can't open is new to the Service.
    beside: BTreeMap<ServiceId, Vec<ResolvedServiceSpec>>,
    /// Whether every Server answered. Otherwise a Service seen nowhere may run on one that
    /// didn't.
    complete: bool,
    /// What the ones that didn't answer last ran, when a Server that answered knows.
    last_ran: Option<LastRan>,
    /// The Services to start again as they last ran, none of which `services` holds.
    returning: BTreeMap<ServiceId, ResolvedServiceSpec>,
    /// Earlier Deploys of this staging, the newest last, that may run on any copy by now.
    handed: Vec<Patch>,
}

/// What the Servers that didn't answer ran when they last reported, by the rows a Server that
/// answered holds: all a new Service could clash with there.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[ts(rename = "PatchLastRan")]
pub struct LastRan {
    /// The Services of the Patch's Namespace.
    names: BTreeSet<ServiceName>,
    /// The hostnames Services of any Namespace publish.
    hostnames: BTreeSet<IngressHost>,
}

impl LastRan {
    /// What `silent` last ran, or `None` when `view` can't vouch for every one of them.
    #[must_use]
    pub fn read(
        view: &RuntimeView,
        silent: &BTreeSet<MachineId>,
        namespace: &Namespace,
    ) -> Option<Self> {
        if !silent.is_subset(&view.vouched()) {
            return None;
        }
        let mut last = Self::default();
        for copy in (view.containers())
            .filter(|copy| silent.contains(&copy.machine_id))
            .filter(|copy| copy.kind == ContainerKind::ServiceContainer)
        {
            last.ran(copy.namespace == *namespace, &copy.resolved_spec);
        }
        Some(last)
    }

    /// `self`, with what the copies kept of a Server's `specs` say it ran.
    #[must_use]
    pub fn and_kept<'a>(
        mut self,
        namespace: &Namespace,
        specs: impl IntoIterator<Item = (&'a Namespace, &'a ResolvedServiceSpec)>,
    ) -> Self {
        for (of, spec) in specs {
            self.ran(of == namespace, spec);
        }
        self
    }

    fn ran(&mut self, here: bool, spec: &ResolvedServiceSpec) {
        if here {
            self.names.insert(spec.name.clone());
        }
        (self.hostnames).extend(explicit_ingress_hosts(&spec.ports).cloned());
    }

    /// Whether Service `name` of the Namespace ran.
    #[must_use]
    pub fn ran_service(&self, name: &ServiceName) -> bool {
        self.names.contains(name)
    }

    fn holds(&self, draft: &RequestedServiceSpec) -> bool {
        self.names.contains(&draft.name)
            || explicit_ingress_hosts(&draft.ports).any(|host| self.hostnames.contains(host))
    }
}

#[derive(Clone, Debug)]
struct Installed {
    name: ServiceName,
    /// The distinct specs its copies run, each with the Service's one replica count.
    specs: Vec<ResolvedServiceSpec>,
    copies: usize,
    /// Whether a copy still says another count, as one a scale kept on a Server that can't
    /// record the new one does.
    recounted: bool,
    /// How its copies run, once [`Base::observing`] read them.
    running: Option<Running>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Running {
    /// The copies that take traffic, which are the ones the planner counts as replicas.
    serving: usize,
    /// Whether any copy is up. None is for a Service a person stopped.
    up: bool,
    /// Whether any copy is stopped, still starting or failing.
    unwell: bool,
}

/// The Services a Deploy cut short left with their old copy stopped and its replacement not
/// in service. No person stopped them, and the next Deploy puts the old copy back.
fn partway(copies: &[&ContainerObservation]) -> BTreeSet<ServiceId> {
    let routed: BTreeSet<_> = (copies.iter())
        .filter(|copy| *copy.rotation() == CopyRotation::In)
        .map(|copy| copy.container_id)
        .collect();
    (copies.iter())
        .filter(|copy| copy.handed_off.is_some())
        .filter(|copy| !(copy.replaced_by).is_some_and(|new| routed.contains(&new)))
        .map(|copy| copy.resolved_spec.service_id)
        .collect()
}

impl Installed {
    /// Whether as many copies serve as `mode` asks for. A Deploy that lands while a Server is
    /// away puts them all on the others.
    fn serves(&self, mode: &ServiceMode) -> bool {
        match (self.running, mode) {
            (None, _) => false,
            (Some(running), ServiceMode::Replicated { replicas }) if running.up => {
                running.serving == replicas.get() as usize
            }
            (Some(_), _) => true,
        }
    }

    /// Whether every copy seen runs `spec`, as the planner judges it, and says its count, and
    /// as many as it asks for serve.
    fn runs(&self, spec: &RequestedServiceSpec) -> bool {
        self.serves(&spec.mode)
            && !self.recounted
            && (self.specs.iter()).all(|running| {
                running.mode == spec.mode && compare_specs(running, spec) == SpecChange::UpToDate
            })
    }

    /// Whether every copy already holds what `edit` sets.
    fn holds(&self, edit: &Edit) -> bool {
        (self.specs.first()).is_some_and(|newest| self.serves(&newest.mode))
            && !(self.recounted && matches!(edit, Edit::Replicas(_)))
            && (self.specs.iter()).all(|running| edit.runs_on(&running.to_requested()))
    }
}

impl Base {
    /// The Namespace's Services from the spec of each copy, newest first, grouped by Service
    /// ID. A group takes the name and the replica count of its first spec: a scale leaves the
    /// copies it keeps on the old count where their Server can't record the new one.
    #[must_use]
    pub fn of<'a>(
        specs: impl IntoIterator<Item = &'a ResolvedServiceSpec>,
        complete: bool,
    ) -> Self {
        let mut services = BTreeMap::<ServiceId, Installed>::new();
        for spec in specs {
            let installed = services
                .entry(spec.service_id)
                .or_insert_with(|| Installed {
                    name: spec.name.clone(),
                    specs: Vec::new(),
                    copies: 0,
                    recounted: false,
                    running: None,
                });
            installed.copies += 1;
            let mut spec = spec.clone();
            if let Some(newest) = installed.specs.first()
                && matches!(newest.mode, ServiceMode::Replicated { .. })
                && matches!(spec.mode, ServiceMode::Replicated { .. })
            {
                let counted = (&newest.mode, &newest.regions, &newest.rows);
                if counted != (&spec.mode, &spec.regions, &spec.rows) {
                    installed.recounted = true;
                    spec.mode = newest.mode.clone();
                    spec.regions.clone_from(&newest.regions);
                    spec.rows.clone_from(&newest.rows);
                }
            }
            if !installed.specs.contains(&spec) {
                installed.specs.push(spec);
            }
        }
        Self {
            services,
            stopped: BTreeMap::new(),
            beside: BTreeMap::new(),
            complete,
            last_ran: None,
            returning: BTreeMap::new(),
            handed: Vec::new(),
        }
    }

    /// Every Service of the Namespace a Server runs, or last ran when it didn't answer. `None`
    /// when no one can tell what such a Server ran.
    #[must_use]
    pub fn names(&self) -> Option<BTreeSet<ServiceName>> {
        let last_ran = match (&self.last_ran, self.complete) {
            (Some(last), _) => last.names.clone(),
            (None, true) => BTreeSet::new(),
            (None, false) => return None,
        };
        let running = self.services.values().map(|installed| &installed.name);
        let returning = self.returning.values().map(|spec| &spec.name);
        Some(
            (running.chain(returning).cloned())
                .chain(last_ran)
                .collect(),
        )
    }

    /// `self`, with Services no Server that answered runs, to start again under their own IDs.
    /// One `self` runs by now, as after an earlier Deploy or once its Server is back, isn't.
    #[must_use]
    pub fn returning<'a>(
        mut self,
        specs: impl IntoIterator<Item = &'a ResolvedServiceSpec>,
    ) -> Self {
        self.returning = (specs.into_iter())
            .filter(|spec| !self.services.contains_key(&spec.service_id))
            .map(|spec| (spec.service_id, spec.clone()))
            .collect();
        self
    }

    /// `self`, with the Patches a person already deployed from the staging that lands now. A
    /// value one of them set is what the next edit of its field was staged over, never
    /// someone else's change, whether it landed on every copy yet, on some or on none.
    #[must_use]
    pub fn handed(mut self, handed: impl IntoIterator<Item = Patch>) -> Self {
        self.handed = handed.into_iter().collect();
        self
    }

    /// `edits` of Service `id` as they land on a copy that runs `spec`.
    fn counted(&self, id: ServiceId, edits: &[Edit], spec: &RequestedServiceSpec) -> Vec<Edit> {
        let set_by = |edit: &Edit| {
            (self.handed.iter())
                .filter_map(|patch| match patch.services().get(&id) {
                    Some(ServiceChange::Edit { edits, .. }) => Some(edits),
                    Some(ServiceChange::Remove { .. }) | None => None,
                })
                .flatten()
                .find(|went| went.field() == edit.field() && went.runs_on(spec))
        };
        (edits.iter().cloned())
            .map(|edit| match set_by(&edit) {
                Some(went) => went.clone().landed_then(edit),
                None => edit,
            })
            .collect()
    }

    /// Whether `running` started from `draft`, or from it as an earlier Deploy of this staging
    /// had it.
    fn drafted(&self, draft: &RequestedServiceSpec, running: &ResolvedServiceSpec) -> bool {
        let earlier = (self.handed.iter())
            .flat_map(Patch::new_services)
            .filter(|earlier| earlier.name == draft.name);
        std::iter::once(draft)
            .chain(earlier)
            .any(|draft| same_draft(draft, running))
    }

    /// `edits` of Service `id` as a person reads them: each from what the newest copy runs.
    pub(super) fn counted_from_newest(&self, id: ServiceId, edits: &[Edit]) -> Vec<Edit> {
        match (self.services.get(&id)).and_then(|installed| installed.specs.first()) {
            Some(newest) => self.counted(id, edits, &newest.to_requested()),
            None => edits.to_vec(),
        }
    }

    /// `self`, with what the Servers that didn't answer last ran.
    #[must_use]
    pub fn last_ran(mut self, last_ran: Option<LastRan>) -> Self {
        self.last_ran = last_ran;
        self
    }

    /// Whether a Server that didn't answer may hold `draft`'s name or a hostname of it.
    fn may_clash(&self, draft: &RequestedServiceSpec) -> bool {
        !self.complete && (self.last_ran.as_ref()).is_none_or(|last| last.holds(draft))
    }

    /// `self`, with the specs of copies that stopped while another copy of their Service runs.
    #[must_use]
    pub fn beside<'a>(
        mut self,
        stopped: impl IntoIterator<Item = &'a ResolvedServiceSpec>,
    ) -> Self {
        for spec in stopped {
            let specs = self.stopped.entry(spec.service_id).or_default();
            if !specs.contains(spec) {
                specs.push(spec.clone());
            }
        }
        self
    }

    pub(super) fn stopped(&self, id: &ServiceId) -> &[ResolvedServiceSpec] {
        self.stopped.get(id).map_or(&[], Vec::as_slice)
    }

    /// The same Services with how many of `copies` serve each. Without it no target is settled.
    #[must_use]
    pub fn observing<'a>(
        mut self,
        copies: impl IntoIterator<Item = &'a ContainerObservation>,
    ) -> Self {
        let copies: Vec<_> = copies.into_iter().collect();
        let partway = partway(&copies);
        for copy in copies {
            let service = copy.resolved_spec.service_id;
            if let Some(installed) = self.services.get_mut(&service) {
                let running = installed.running.get_or_insert_default();
                let partway = partway.contains(&service);
                running.serving += usize::from(copy.serves());
                running.up |= partway || !copy.runtime.at_rest();
                running.unwell |= !partway && !copy.runtime.may_serve();
            }
        }
        self
    }

    /// The Service's count when its copies disagree on it: the newest copy's, which a Deploy
    /// that edits none runs.
    #[must_use]
    pub(super) fn disputed_count(&self, id: &ServiceId) -> Option<super::Replicas> {
        let installed = self
            .services
            .get(id)
            .filter(|installed| installed.recounted)?;
        (installed.specs.first()).map(|newest| super::Replicas::of(&newest.to_requested()))
    }

    /// `self`, with the specs of replaced copies that still run beside the newest version.
    #[must_use]
    pub fn running_beside<'a>(
        mut self,
        replaced: impl IntoIterator<Item = &'a ResolvedServiceSpec>,
    ) -> Self {
        for spec in replaced {
            let specs = self.beside.entry(spec.service_id).or_default();
            if !specs.contains(spec) {
                specs.push(spec.clone());
            }
        }
        self
    }

    pub(super) fn replaced(&self, id: &ServiceId) -> &[ResolvedServiceSpec] {
        self.beside.get(id).map_or(&[], Vec::as_slice)
    }

    fn named(&self, name: &ServiceName) -> Vec<(ServiceId, &Installed)> {
        (self.services.iter())
            .filter(|(_, installed)| installed.name == *name)
            .map(|(id, installed)| (*id, installed))
            .collect()
    }

    /// How a removal names Service `id`: by its name, or by its ID while another Service
    /// holds that name too, as after a Server that was off comes back.
    fn removal(&self, id: ServiceId, installed: &Installed) -> ServiceName {
        match self.named(&installed.name).as_slice() {
            [_] => installed.name.clone(),
            _ => ServiceName::parse(id.as_str()).expect("32 hex digits are a Service name"),
        }
    }

    /// Each Service by ID, with its name and the distinct specs its copies run.
    pub fn services(
        &self,
    ) -> impl Iterator<Item = (ServiceId, &ServiceName, &[ResolvedServiceSpec])> {
        (self.services.iter())
            .map(|(id, installed)| (*id, &installed.name, installed.specs.as_slice()))
    }

    /// The Services a Deploy may place again as they run. Planning one that is stopped,
    /// crashing or mid-Deploy would start its copies anew, and one on a bare tag would have
    /// to change image to be signed.
    pub fn placeable(&self) -> impl Iterator<Item = (ServiceId, &ServiceName)> {
        self.placed_as_run(false)
    }

    /// The Services left out of [`Self::placeable`] only for a copy that isn't well.
    pub fn unwell(&self) -> impl Iterator<Item = (ServiceId, &ServiceName)> {
        self.placed_as_run(true)
    }

    fn placed_as_run(&self, unwell: bool) -> impl Iterator<Item = (ServiceId, &ServiceName)> {
        (self.services.iter())
            .filter(move |(_, installed)| {
                (installed.running).is_some_and(|running| running.unwell == unwell)
                    && self.as_it_runs(installed).is_some()
            })
            .map(|(id, installed)| (*id, &installed.name))
    }

    fn as_it_runs(&self, installed: &Installed) -> Option<RequestedServiceSpec> {
        let [spec] = installed.specs.as_slice() else {
            return None;
        };
        let up = (installed.running).is_some_and(|running| running.up);
        let alone = self.named(&installed.name).len() == 1;
        let requested = spec.to_requested();
        (up && alone
            && content_addressed(&spec.container.image)
            && compare_specs(spec, &requested) == SpecChange::UpToDate)
            .then_some(requested)
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.complete
    }
}

/// What a Patch makes of the Servers' specs: the spec each changed Service deploys, the
/// Services it removes, and what it can't land.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PatchOverlay")]
pub struct Overlay {
    pub targets: Vec<Target>,
    /// As [`ServiceRemovals`] names them.
    pub removals: Vec<ServiceName>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PatchTarget")]
pub struct Target {
    /// `None` for a new Service, which gets its ID when a Deploy starts it.
    pub service_id: Option<ServiceId>,
    #[serde(serialize_with = "as_declared")]
    pub spec: RequestedServiceSpec,
    /// Every copy seen already runs `spec` and enough of them serve, as after an earlier
    /// Deploy of this Patch.
    pub settled: bool,
}

/// `spec` with its Volumes under the names it declares. A spec landed on a running one holds
/// the names its Servers gave them, and signing one of those would add the Namespace again.
fn as_declared<S: Serializer>(
    spec: &RequestedServiceSpec,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut spec = spec.clone();
    spec.mount_graph.unscope();
    spec.serialize(serializer)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PatchConflict")]
pub struct Conflict {
    pub service: ServiceName,
    pub service_id: Option<ServiceId>,
    pub kind: ConflictKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "conflict", rename_all = "snake_case")]
#[ts(rename = "PatchConflictKind")]
pub enum ConflictKind {
    /// A Server runs a value of `field` that is neither the edit's base nor its result:
    /// someone deployed another change since it was staged.
    Moved { field: Field },
    /// The Service's copies run `versions` specs that stay different with the Patch
    /// landed on each, so no one spec is the Service's to edit.
    Mixed { versions: usize },
    /// No Server runs the Service any longer.
    Gone,
    /// No Server that answered runs the Service, and some didn't answer. A new Service is this
    /// only when one of those last ran its name or a hostname of it, or nobody knows.
    Unread,
    /// A new Service's name is taken by a running Service with another spec.
    Taken,
    /// The Service's only edits are its update settings, which a Server takes only with a
    /// new copy: stage them with a change that starts one.
    UpdateOnly,
    /// The change names the Service `staged`, but the Servers run another Service under
    /// its ID: it would land on a Service its reader never saw named.
    Renamed { staged: ServiceName },
    /// The Service would run more than one copy on `volume`, which takes one writer, so no
    /// Server would start the second.
    OneWriter { volume: String },
    /// The Service would move onto `volume`, which Service `by` mounts, running or stopped,
    /// and they don't both share it.
    InUse { volume: String, by: ServiceName },
    /// Once every edit landed, the Service's config files and mounts don't agree: a mount
    /// names a file it doesn't have, or two files share a name.
    InvalidConfigs { why: String },
}

/// Land `patch` on `base`. Deterministic: the same Patch on the same specs always gives the
/// same Overlay, and an Overlay's own result as the base, once its copies serve, gives every
/// target settled.
#[must_use]
pub fn overlay(patch: &Patch, base: &Base) -> Overlay {
    let mut overlay = Overlay::default();
    for (id, spec) in &base.returning {
        let edits = match patch.services().get(id) {
            Some(ServiceChange::Remove { .. }) => continue,
            Some(ServiceChange::Edit { edits, .. }) => edits.as_slice(),
            None => &[],
        };
        overlay.bring_back(*id, spec, edits, base);
    }
    for (id, change) in patch.services() {
        if base.returning.contains_key(id) && matches!(change, ServiceChange::Edit { .. }) {
            continue;
        }
        let Some(installed) = base.services.get(id) else {
            let kind = match (change, base.complete) {
                (ServiceChange::Remove { .. }, true) => continue,
                (ServiceChange::Edit { .. }, true) => ConflictKind::Gone,
                (_, false) => ConflictKind::Unread,
            };
            overlay.conflicts.push(Conflict {
                service: change.name().clone(),
                service_id: Some(*id),
                kind,
            });
            continue;
        };
        if installed.name != *change.name() {
            overlay.conflicts.push(Conflict {
                service: installed.name.clone(),
                service_id: Some(*id),
                kind: ConflictKind::Renamed {
                    staged: change.name().clone(),
                },
            });
            continue;
        }
        let edits = match change {
            ServiceChange::Remove { .. } => {
                overlay.removals.push(base.removal(*id, installed));
                continue;
            }
            ServiceChange::Edit { edits, .. } => edits,
        };
        if edits.iter().all(|edit| matches!(edit, Edit::Update(_))) {
            overlay.conflicts.push(Conflict {
                service: installed.name.clone(),
                service_id: Some(*id),
                kind: ConflictKind::UpdateOnly,
            });
            continue;
        }
        let mut moved = BTreeSet::new();
        let mut invalid = None;
        let landed: Vec<RequestedServiceSpec> = (installed.specs.iter())
            .map(|spec| {
                let mut spec = spec.to_requested();
                let edits = base.counted(*id, edits, &spec);
                let result = super::land_edits(&edits, &mut spec);
                moved.extend(result.moved);
                invalid = invalid.take().or(result.invalid_configs);
                spec
            })
            .collect();
        if !moved.is_empty() || invalid.is_some() {
            overlay
                .conflicts
                .extend(moved.into_iter().map(|field| Conflict {
                    service: installed.name.clone(),
                    service_id: Some(*id),
                    kind: ConflictKind::Moved { field },
                }));
            if let Some(super::InvalidConfigs(why)) = invalid {
                overlay.conflicts.push(Conflict {
                    service: installed.name.clone(),
                    service_id: Some(*id),
                    kind: ConflictKind::InvalidConfigs { why },
                });
            }
            continue;
        }
        if let Some(volume) = switched_beside_another(edits, installed.specs.iter(), &landed) {
            overlay.conflicts.push(Conflict {
                service: installed.name.clone(),
                service_id: Some(*id),
                kind: ConflictKind::OneWriter { volume },
            });
            continue;
        }
        overlay.settle(Some(*id), installed, landed);
    }
    for draft in patch.new_services() {
        // A Deploy can't retire a name and start it again in one plan.
        if overlay.removals.contains(&draft.name) {
            overlay.conflicts.push(Conflict {
                service: draft.name.clone(),
                service_id: None,
                kind: ConflictKind::Taken,
            });
            continue;
        }
        match base.named(&draft.name).as_slice() {
            [] if (base.returning.values()).any(|spec| spec.name == draft.name) => {
                overlay.conflicts.push(Conflict {
                    service: draft.name.clone(),
                    service_id: None,
                    kind: ConflictKind::Taken,
                });
            }
            [] if base.may_clash(draft) => overlay.conflicts.push(Conflict {
                service: draft.name.clone(),
                service_id: None,
                kind: ConflictKind::Unread,
            }),
            [] => overlay.targets.push(Target {
                service_id: None,
                spec: draft.clone(),
                settled: false,
            }),
            // An earlier Deploy of this Patch started it, its tag pinned or its build made.
            [(id, installed)] if installed.specs.iter().all(|spec| base.drafted(draft, spec)) => {
                let mut started = draft.clone();
                if let Some(newest) = installed.specs.first()
                    && started.container.image == pending_image(&draft.name)
                {
                    (started.container.image).clone_from(&newest.container.image);
                }
                let landed = vec![started; installed.specs.len()];
                let pins: Vec<&String> = (installed.specs.iter())
                    .map(|spec| &spec.container.image)
                    .collect();
                overlay.settle(Some(*id), installed, with_pins(landed, &pins));
            }
            held => overlay.conflicts.push(Conflict {
                service: draft.name.clone(),
                service_id: held.first().map(|(id, _)| *id),
                kind: ConflictKind::Taken,
            }),
        }
    }
    overlay.refuse_second_writers(base);
    overlay.refuse_volumes_in_use(patch, base);
    overlay
        .targets
        .sort_by(|left, right| left.spec.name.cmp(&right.spec.name));
    overlay.removals.sort();
    overlay
}

/// The part of `patch` the Servers already run, whoever deployed it: each edit every copy
/// holds, each new Service that runs as drafted, and each removal of a Service that runs
/// nowhere. Nothing while a Server is unread, since it may run something else.
#[must_use]
pub fn already_runs(patch: &Patch, base: &Base) -> Patch {
    let mut done = Patch::empty(patch.namespace().clone());
    if !base.complete {
        return done;
    }
    for (id, change) in patch.services() {
        match (change, base.services.get(id)) {
            (ServiceChange::Remove { name }, None) => done.remove(*id, name.clone()),
            (ServiceChange::Edit { name, edits }, Some(installed)) if installed.name == *name => {
                for edit in edits.iter().filter(|edit| installed.holds(edit)) {
                    done.stage(*id, name.clone(), edit.clone());
                }
            }
            (ServiceChange::Remove { .. }, Some(_)) | (ServiceChange::Edit { .. }, _) => {}
        }
    }
    for draft in patch.new_services() {
        if let [(_, installed)] = base.named(&draft.name).as_slice()
            && !installed.recounted
            && installed.serves(&draft.mode)
            && installed.specs.iter().all(|spec| same_draft(draft, spec))
        {
            done.put_new(draft.clone());
        }
    }
    done
}

impl Overlay {
    /// Start Service `id` again as `spec`, with the `edits` staged for it.
    fn bring_back(
        &mut self,
        id: ServiceId,
        spec: &ResolvedServiceSpec,
        edits: &[Edit],
        base: &Base,
    ) {
        let mut landing = spec.to_requested();
        let landed = super::land_edits(edits, &mut landing);
        let taken = (!base.named(&spec.name).is_empty()).then_some(ConflictKind::Taken);
        let invalid = (landed.invalid_configs)
            .map(|super::InvalidConfigs(why)| ConflictKind::InvalidConfigs { why });
        let refused: Vec<_> = (landed.moved.into_iter())
            .map(|field| ConflictKind::Moved { field })
            .chain(invalid)
            .chain(taken)
            .map(|kind| Conflict {
                service: spec.name.clone(),
                service_id: Some(id),
                kind,
            })
            .collect();
        if refused.is_empty() {
            self.targets.push(Target {
                service_id: Some(id),
                spec: landing,
                settled: false,
            });
        }
        self.conflicts.extend(refused);
    }

    /// One target for a Service whose specs, each with the Patch landed, are `landed`, or
    /// a [`ConflictKind::Mixed`] when they still differ.
    fn settle(
        &mut self,
        id: Option<ServiceId>,
        installed: &Installed,
        landed: Vec<RequestedServiceSpec>,
    ) {
        let mut distinct: Vec<RequestedServiceSpec> = Vec::new();
        for spec in unify_pins(landed) {
            if !distinct.contains(&spec) {
                distinct.push(spec);
            }
        }
        let landed = distinct;
        match landed.as_slice() {
            [spec] => self.targets.push(Target {
                service_id: id,
                settled: installed.runs(spec),
                spec: spec.clone(),
            }),
            versions => self.conflicts.push(Conflict {
                service: installed.name.clone(),
                service_id: id,
                kind: ConflictKind::Mixed {
                    versions: versions.len(),
                },
            }),
        }
    }

    /// Whether this deploys exactly `signed`, every field of it, a tag at whichever digest it
    /// was signed at.
    #[must_use]
    pub fn deploys(&self, signed: &RequestedServiceSpec) -> bool {
        let mut signed = signed.clone();
        signed.mount_graph.unscope();
        (self.targets.iter())
            .filter(|target| target.spec.name == signed.name)
            .any(|target| {
                let mut spec = target.spec.clone();
                spec.mount_graph.unscope();
                if pins_tag(&spec.container.image, &signed.container.image) {
                    spec.container.image.clone_from(&signed.container.image);
                }
                spec == signed
            })
    }

    /// Refuse each target that adds a copy beside the one writer its size-limited Volume takes.
    /// One that already has that many, as copies on Servers that each hold the Volume, still
    /// deploys.
    fn refuse_second_writers(&mut self, base: &Base) {
        self.targets.retain(|target| {
            let ServiceMode::Replicated { replicas } = target.spec.mode else {
                return true;
            };
            let running = target.service_id.and_then(|id| base.services.get(&id));
            let runs = running.map_or(1, |installed| match installed.specs.first() {
                Some(ResolvedServiceSpec {
                    mode: ServiceMode::Replicated { replicas },
                    ..
                }) => installed.copies.max(replicas.get() as usize),
                _ => installed.copies,
            });
            let mut spec = target.spec.clone();
            spec.mount_graph.unscope();
            let volume = (spec.volume_graph().mounted_provisioned_volumes())
                .find(|volume| !spec.container.shared_writes.contains(&volume.reference))
                .and_then(|volume| volume.source.docker_volume_name());
            let Some(volume) = volume.filter(|_| replicas.get() as usize > runs.max(1)) else {
                return true;
            };
            self.conflicts.push(Conflict {
                service: target.spec.name.clone(),
                service_id: target.service_id,
                kind: ConflictKind::OneWriter {
                    volume: volume.to_string(),
                },
            });
            false
        });
    }

    /// Refuse each target the Patch moves onto a Volume another Service mounts, as it runs or
    /// as the Patch lands it, unless both share its writes. Its Server would refuse the new
    /// copy only once the old one stopped.
    fn refuse_volumes_in_use(&mut self, patch: &Patch, base: &Base) {
        let mounts: Vec<Mounts> = (base.services.values())
            .flat_map(|installed| &installed.specs)
            .flat_map(|spec| {
                mounts(
                    &spec.name,
                    spec.volume_graph(),
                    &spec.container.shared_writes,
                )
            })
            .chain((self.targets.iter()).flat_map(|target| {
                let spec = &target.spec;
                mounts(
                    &spec.name,
                    spec.volume_graph(),
                    &spec.container.shared_writes,
                )
            }))
            .collect();
        let refused: Vec<Conflict> = (self.targets.iter())
            .filter_map(|target| {
                let service = &target.spec.name;
                let onto = patch.volumes_switched_to(&target.service_id?);
                let used = mounts.iter().find(|used| {
                    used.by != *service
                        && onto.contains(&&used.volume)
                        && !(used.shared
                            && (mounts.iter()).any(|own| {
                                own.by == *service && own.volume == used.volume && own.shared
                            }))
                })?;
                Some(Conflict {
                    service: service.clone(),
                    service_id: target.service_id,
                    kind: ConflictKind::InUse {
                        volume: used.volume.to_string(),
                        by: used.by.clone(),
                    },
                })
            })
            .collect();
        self.targets.retain(|target| {
            !(refused.iter()).any(|conflict| conflict.service == target.spec.name)
        });
        self.conflicts.extend(refused);
    }

    /// Also target each Service in `placed` as it runs, unless the Patch names it, so the
    /// planner decides which Servers its copies belong on now. One that isn't well is left
    /// out unless `even_unwell`, which is only for asking: deploying it restarts its copies.
    pub fn place(&mut self, base: &Base, placed: &BTreeSet<ServiceId>, even_unwell: bool) {
        for (id, installed) in &base.services {
            let named = (self.targets.iter()).any(|target| target.spec.name == installed.name)
                || self.removals.contains(&base.removal(*id, installed));
            let well = (installed.running).is_some_and(|running| !running.unwell);
            if placed.contains(id)
                && !named
                && (well || even_unwell)
                && let Some(spec) = base.as_it_runs(installed)
            {
                self.targets.push(Target {
                    service_id: Some(*id),
                    spec,
                    settled: false,
                });
            }
        }
    }

    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.targets.is_empty() && self.removals.is_empty()
    }

    /// The Deploy of this Overlay on `base`: its targets and removals alone, never a prune
    /// of what it doesn't name. Every other Service `base` runs one spec of rides along
    /// unselected, as what a target's pre-start snapshot or dependency reads. `None` when
    /// it changes nothing, since an empty target with nothing selected would retire the
    /// whole Namespace.
    ///
    /// Of each of those in `tidied`, the Deploy also removes the copies an earlier one left.
    ///
    /// # Errors
    /// The conflicts, when there are any: no part of a Patch deploys while one stands.
    pub fn intent(
        &self,
        base: &Base,
        tidied: &BTreeSet<ServiceId>,
        namespace: crate::Namespace,
        mut options: PlanOptions,
    ) -> Result<Option<DeployIntent>, &[Conflict]> {
        if !self.conflicts.is_empty() {
            return Err(&self.conflicts);
        }
        let removals = ServiceRemovals::from_names(self.removals.iter().cloned());
        let named: BTreeSet<&ServiceName> = (self.targets.iter())
            .map(|target| &target.spec.name)
            .chain(&self.removals)
            .collect();
        let tidied: BTreeSet<&ServiceName> = (base.services.iter())
            .filter(|(id, installed)| tidied.contains(id) && installed.specs.len() == 1)
            .filter(|(id, installed)| !removals.take(id, &installed.name))
            .map(|(_, installed)| &installed.name)
            .filter(|name| !named.contains(name))
            .collect();
        if named.is_empty() && tidied.is_empty() {
            return Ok(None);
        }
        options.returning = (self.targets.iter())
            .filter_map(|target| Some((target.spec.name.clone(), target.service_id?)))
            .filter(|(_, id)| base.returning.contains_key(id))
            .collect();
        options.tidied = tidied.iter().map(|name| (*name).clone()).collect();
        options.selected = (named.union(&tidied))
            .map(|name| ServiceAttempt {
                name: (*name).clone(),
            })
            .collect();
        let unchanged = (base.services.iter())
            .filter(|(id, installed)| {
                !named.contains(&installed.name) && !removals.take(id, &installed.name)
            })
            .filter_map(|(_, installed)| match installed.specs.as_slice() {
                [spec] => Some(spec.to_requested()),
                _ => None,
            });
        let target = (self.targets.iter())
            .map(|target| target.spec.clone())
            .chain(unchanged)
            .collect();
        options.removals = removals;
        options.prune = PruneScope::Removals;
        Ok(Some(DeployIntent::new(namespace, target, options)))
    }
}

/// Whether `running` is `draft` as a Deploy started it: the same spec, its image the
/// draft's tag pinned to a digest, or the build a draft added from GitHub waited for.
pub(super) fn same_draft(draft: &RequestedServiceSpec, running: &ResolvedServiceSpec) -> bool {
    let mut pinned = draft.clone();
    let (waits, runs) = (&draft.container.image, &running.container.image);
    let built = *waits == pending_image(&draft.name)
        && content_addressed(runs)
        && runs.starts_with(&format!("{BUILD_REPOSITORY_PREFIX}{}@", draft.name));
    if built || pins_tag(waits, runs) {
        pinned.container.image.clone_from(&running.container.image);
    }
    running.mode == pinned.mode && compare_specs(running, &pinned) == SpecChange::UpToDate
}

/// `landed` with each tag image set to the pin a running spec holds of that tag, when the
/// running specs hold exactly one.
fn with_pins(
    mut landed: Vec<RequestedServiceSpec>,
    images: &[&String],
) -> Vec<RequestedServiceSpec> {
    let pins: BTreeSet<&String> = images.iter().copied().collect();
    for spec in &mut landed {
        if let Some(pin) = only_pin(&spec.container.image, pins.iter().copied()) {
            spec.container.image = pin;
        }
    }
    landed
}

/// `landed` with a tag image set to its one pinned form among `landed`, so copies that a
/// killed Deploy left on the tag's pin and copies it never reached finish on the same image.
fn unify_pins(landed: Vec<RequestedServiceSpec>) -> Vec<RequestedServiceSpec> {
    let images: Vec<String> = landed
        .iter()
        .map(|spec| spec.container.image.clone())
        .collect();
    with_pins(landed, &images.iter().collect::<Vec<_>>())
}

fn only_pin<'a>(image: &str, images: impl Iterator<Item = &'a String>) -> Option<String> {
    if content_addressed(image) {
        return None;
    }
    let mut pins = images.filter(|candidate| pins_tag(image, candidate));
    match (pins.next(), pins.next()) {
        (Some(pin), None) => Some(pin.clone()),
        _ => None,
    }
}

/// The Volume `edits` move a Service onto though it runs or would run more than one copy: one
/// still on the old Volume would write data the new one never sees.
fn switched_beside_another<'a>(
    edits: &[Edit],
    installed: impl Iterator<Item = &'a ResolvedServiceSpec>,
    landed: &[RequestedServiceSpec],
) -> Option<String> {
    let one = |mode: &ServiceMode| matches!(mode, ServiceMode::Replicated { replicas } if replicas.get() == 1);
    let alone = (installed.map(|spec| &spec.mode))
        .chain(landed.iter().map(|spec| &spec.mode))
        .all(one);
    let onto = edits.iter().find_map(|edit| {
        let Edit::Volume { to, .. } = edit else {
            return None;
        };
        Some(to.name.to_string())
    })?;
    (!alone).then_some(onto)
}

/// A Volume a Service mounts, by the name it declares.
struct Mounts {
    by: ServiceName,
    volume: DockerVolumeName,
    shared: bool,
}

fn mounts(
    by: &ServiceName,
    graph: &ServiceVolumeGraph,
    shared: &BTreeSet<ServiceVolumeReference>,
) -> Vec<Mounts> {
    (graph.mounted_volumes())
        .filter_map(|volume| {
            Some(Mounts {
                by: by.clone(),
                volume: volume.source.declared_name()?.clone(),
                shared: shared.contains(&volume.reference),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "overlay_tests.rs"]
mod tests;
