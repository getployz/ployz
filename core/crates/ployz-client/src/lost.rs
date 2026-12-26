//! The Services no Server that answers runs, by the copies the others keep of what each Server
//! ran, so a person can start them on another Server or let go of them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ployz_core::{
    Claim, DropPeerSpecsRequest, InspectRequest, LIST_PEER_SPECS_CAPABILITY, ListPeerSpecsRequest,
    MachineId, MachineName, MachineObservation, MachineTarget, Namespace, PeerSpec, PeerSpecs,
    Place, PullPolicy, RawVolumeSource, ResolvedServiceSpec, ServiceId, ServiceName,
    WireGuardObservation, op,
};
use serde::Serialize;

use crate::cluster::{Call, unanswered_kept};
use crate::connect::Client;
use crate::image::available_variant;
use crate::patch::Observed;

/// How long one Server has to answer for the copies it keeps.
const COPIES_WITHIN: Duration = Duration::from_secs(10);

/// The copies the Servers that answered keep of what each other Server ran.
#[derive(Clone, Debug, Default)]
pub struct Copies {
    specs: Vec<PeerSpec>,
    /// The Servers one of them keeps every Service of.
    whole: BTreeSet<MachineId>,
}

/// A Service no Server that answers runs, as its newest copy says it was.
#[derive(Clone, Debug, Serialize)]
pub struct Lost {
    pub namespace: Namespace,
    pub service: ServiceName,
    pub service_id: ServiceId,
    /// The Server its newest copy ran on, by its name now, or by the one it had when it was
    /// copied once it left the Cluster.
    pub server: MachineName,
    #[serde(skip)]
    pub server_id: MachineId,
    /// Whether that Server left the Cluster, rather than didn't answer.
    pub server_left: bool,
    #[serde(skip)]
    pub spec: ResolvedServiceSpec,
    /// Why a deploy doesn't start it again, if it doesn't.
    pub held: Option<Held>,
}

/// Why a lost Service doesn't start on another Server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Held {
    /// It keeps data in these Volumes or host folders, and would start without it.
    Data { volumes: Vec<String> },
    /// Its image was built here or never pulled, and no Server that answers has it.
    Image,
    /// It is a pull request's preview, which a push starts.
    Preview,
    /// A person had stopped it.
    Stopped,
}

impl From<Vec<PeerSpecs>> for Copies {
    fn from(answers: Vec<PeerSpecs>) -> Self {
        let mut copies = Self::default();
        for answer in answers {
            copies.specs.extend(answer.specs);
            copies.whole.extend(answer.whole);
        }
        copies
    }
}

impl Copies {
    /// What each Server that answered `live` keeps.
    pub async fn read(client: &Client, live: &Observed) -> Self {
        let asked = answering(live, LIST_PEER_SPECS_CAPABILITY).map(|seen| async move {
            let target = MachineTarget::from(&seen.machine.id);
            let read = client.call_shared::<op::ListPeerSpecs>(
                ListPeerSpecsRequest {},
                Call::once().to(&target),
            );
            tokio::time::timeout(COPIES_WITHIN, read).await.ok()?.ok()
        });
        let answers: Vec<_> = futures_util::future::join_all(asked).await;
        answers.into_iter().flatten().collect::<Vec<_>>().into()
    }

    /// What `machines` last ran, or `None` when the copies of one of them aren't whole.
    pub(crate) fn of(
        &self,
        machines: &BTreeSet<MachineId>,
    ) -> Option<Vec<(&Namespace, &ResolvedServiceSpec)>> {
        machines.is_subset(&self.whole).then(|| {
            (self.specs.iter())
                .filter(|copy| machines.contains(&copy.machine_id))
                .map(|copy| (&copy.namespace, &copy.spec))
                .collect()
        })
    }

    /// The Services only Servers that didn't answer `live`, or that left the Cluster, ran. A
    /// Server that answered says itself what it runs, whatever a copy of it says.
    #[must_use]
    pub fn lost(&self, live: &Observed) -> Vec<Lost> {
        let silent = live.silent();
        let answered: BTreeSet<MachineId> = (live.machines.iter())
            .map(|seen| seen.machine.id)
            .filter(|machine| !silent.contains(machine))
            .collect();
        let mut newest = BTreeMap::<(&Namespace, &ServiceName), &PeerSpec>::new();
        for copy in &self.specs {
            if answered.contains(&copy.machine_id)
                || copy.namespace.is_system()
                || live.holds(&copy.namespace, copy.spec.service_id, &copy.spec.name)
            {
                continue;
            }
            let held = newest
                .entry((&copy.namespace, &copy.spec.name))
                .or_insert(copy);
            if (copy.r#gen, copy.copied_at) > (held.r#gen, held.copied_at) {
                *held = copy;
            }
        }
        (newest.into_values())
            .map(|copy| Lost {
                held: held(copy),
                namespace: copy.namespace.clone(),
                service: copy.spec.name.clone(),
                service_id: copy.spec.service_id,
                server: (live.machines.iter())
                    .find(|seen| seen.machine.id == copy.machine_id)
                    .map_or(&copy.machine_name, |seen| &seen.machine.name)
                    .clone(),
                server_id: copy.machine_id,
                server_left: !silent.contains(&copy.machine_id),
                spec: copy.spec.clone(),
            })
            .collect()
    }
}

/// The Services no Server that answered `live` runs, with each whose image none of them has
/// held, or `None` when a Server that didn't answer may be up: it may run any of them. One
/// `live` left out has `within` to answer.
pub async fn read(client: &Client, live: &Observed, within: Duration) -> Option<Vec<Lost>> {
    let (off, copies) = tokio::join!(all_off(client, live, within), Copies::read(client, live));
    if !off {
        return None;
    }
    let mut lost = copies.lost(live);
    let silent = live.silent();
    let answered: Vec<_> = (live.machines.iter())
        .map(|seen| seen.machine.clone())
        .filter(|machine| !silent.contains(&machine.id))
        .collect();
    for service in &mut lost {
        let container = &service.spec.container;
        let only_here = ployz_core::is_built_image(&container.image)
            || container.pull_policy == PullPolicy::Never;
        if !only_here || matches!(service.held, Some(Held::Data { .. } | Held::Preview)) {
            continue;
        }
        let stores = client.list_images(None, &answered).await;
        let has = stores.successes.iter().any(|store| {
            (answered.iter())
                .filter(|machine| machine.id == store.machine_id)
                .any(|machine| {
                    let architecture = &machine.runtime.architecture;
                    available_variant(&store.value.images, &container.image, architecture).is_some()
                })
        });
        if !has {
            service.held = Some(Held::Image);
        }
    }
    Some(lost)
}

/// Whether every Server missing from `live` is off: this client asked it and heard nothing,
/// or has no way to ask it and the entry's WireGuard sees it down. Membership doesn't say
/// so: the entry can be cut off from a Server this client reaches, and just after a restart
/// it knows none. So each one `live` left out is asked here.
async fn all_off(client: &Client, live: &Observed, within: Duration) -> bool {
    if (live.failures.iter()).any(|failure| !failure.error.target_unanswered()) {
        return false;
    }
    let left_out = (live.machines.iter()).filter(|seen| live.omitted.contains(&seen.machine.id));
    let off = left_out.map(|seen| async move {
        let target = MachineTarget::from(&seen.machine.id);
        let request = InspectRequest::default();
        let asked = (client.clone())
            .call::<op::Inspect>(request, Call::read().to(&target).budget(within))
            .await;
        asked.is_err_and(|error| {
            let unasked = error.unreached();
            unanswered_kept(error).target_unanswered()
                || (unasked && matches!(seen.wireguard, Some(WireGuardObservation::Down { .. })))
        })
    });
    (futures_util::future::join_all(off).await)
        .into_iter()
        .all(|off| off)
}

/// Have each Server that answered `live` drop the copies it keeps of Service `id`. Returns
/// the Servers that may still keep one: each that didn't answer or didn't drop it. A Server
/// too old to keep copies isn't asked.
pub async fn drop_copies(
    client: &Client,
    live: &Observed,
    namespace: &Namespace,
    id: ServiceId,
) -> BTreeMap<MachineId, MachineName> {
    let asked = answering(live, LIST_PEER_SPECS_CAPABILITY).map(|seen| async move {
        let target = MachineTarget::from(&seen.machine.id);
        let request = DropPeerSpecsRequest {
            namespace: namespace.clone(),
            service_id: id,
        };
        let drop = client.call_shared::<op::DropPeerSpecs>(request, Call::once().to(&target));
        let dropped = tokio::time::timeout(COPIES_WITHIN, drop).await;
        (!matches!(dropped, Ok(Ok(_)))).then_some(seen)
    });
    let failed = futures_util::future::join_all(asked).await;
    let silent = live.silent();
    let off = (live.machines.iter()).filter(|seen| silent.contains(&seen.machine.id));
    (failed.into_iter().flatten().chain(off))
        .map(|seen| (seen.machine.id, seen.machine.name.clone()))
        .collect()
}

/// The Servers that answered `live` and have `capability`.
fn answering<'a>(
    live: &'a Observed,
    capability: &'static str,
) -> impl Iterator<Item = &'a MachineObservation> {
    let silent = live.silent();
    (live.machines.iter()).filter(move |seen| {
        !silent.contains(&seen.machine.id)
            && seen.machine.runtime.claim(capability) == Claim::Advertises
    })
}

fn held(copy: &PeerSpec) -> Option<Held> {
    let volumes: BTreeSet<String> = (copy.spec.volume_graph().mounted_volumes())
        .filter_map(|volume| match volume.source.kind() {
            RawVolumeSource::Tmpfs { .. } => None,
            RawVolumeSource::Bind { machine_path, .. } => Some(machine_path.to_string()),
            RawVolumeSource::External { .. }
            | RawVolumeSource::Ordinary { .. }
            | RawVolumeSource::Provisioned { .. } => Some(volume.reference.to_string()),
        })
        .collect();
    if !volumes.is_empty() {
        return Some(Held::Data {
            volumes: volumes.into_iter().collect(),
        });
    }
    if matches!(copy.namespace.place(), Place::Preview { .. }) {
        return Some(Held::Preview);
    }
    copy.stopped.then_some(Held::Stopped)
}

#[cfg(test)]
#[path = "lost_tests.rs"]
mod tests;
