//! The Services no Server that answers runs, by the copies the others keep of what each Server
//! ran, so a person can start them on another Server or let go of them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ployz_core::{
    Claim, DropPeerSpecsRequest, LIST_PEER_SPECS_CAPABILITY, ListMachinesRequest,
    ListPeerSpecsRequest, MachineId, MachineName, MachineObservation, MachineTarget,
    MembershipObservation, Namespace, PeerSpec, PeerSpecs, Place, PullPolicy, RawVolumeSource,
    ResolvedServiceSpec, Retry, ServiceId, ServiceName, WireGuardObservation, op,
};
use serde::Serialize;

use crate::cluster::{Call, Deadline};
use crate::connect::{Client, observe_read_timeout};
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

/// What [`read`] found.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// The Services no Server runs any longer, or `None` when one of `unsure` may run any of
    /// them, since nobody holds its whole copies.
    pub lost: Option<Vec<Lost>>,
    pub unsure: Vec<Unsure>,
}

/// A Server that didn't say what it runs and may be up, so nothing it ran is lost.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Unsure {
    pub server: MachineName,
    pub seen: Seen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    /// It answers this client, or the entry hears it.
    Up,
    /// It doesn't answer. If it is off, the others see so within minutes.
    Silent,
    /// It doesn't answer, and too few Servers answer here to ever tell that it is off.
    OutOfReach,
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
                Call::once()
                    .to(&target)
                    .within(Deadline::Target(COPIES_WITHIN)),
            );
            read.await.ok()
        });
        let answers: Vec<_> = futures_util::future::join_all(asked).await;
        answers.into_iter().flatten().collect::<Vec<_>>().into()
    }

    /// What every copy kept says ran.
    pub fn specs(&self) -> impl Iterator<Item = &ResolvedServiceSpec> {
        self.specs.iter().map(|copy| &copy.spec)
    }

    /// Whether a copy kept says `name` ever ran in `namespace`.
    pub(crate) fn ran(&self, namespace: &Namespace, name: &ServiceName) -> bool {
        (self.specs.iter()).any(|copy| copy.namespace == *namespace && copy.spec.name == *name)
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

    /// The Services that ran on Servers that are `off` or left the Cluster, and that no other
    /// Server runs: one that answered `live` says so itself, however old the copies others keep
    /// of it are, and the copies of a silent one say it. `None` when a Server that is neither
    /// answered nor `off` has no whole copies: it may run any of them.
    #[must_use]
    pub fn lost(&self, live: &Observed, off: &BTreeSet<MachineId>) -> Option<Vec<Lost>> {
        let unsure = &live.silent() - off;
        if !unsure.is_subset(&self.whole) {
            return None;
        }
        let listed: BTreeSet<_> = live.machines.iter().map(|seen| seen.machine.id).collect();
        let of = |copy: &&PeerSpec, servers: &BTreeSet<_>| servers.contains(&copy.machine_id);
        let kept: Vec<_> = (self.specs.iter())
            .filter(|copy| of(copy, &unsure))
            .collect();
        let gone = (self.specs.iter()).filter(|copy| !of(copy, &(&listed - off)));
        let mut newest = BTreeMap::<(&Namespace, &ServiceName), &PeerSpec>::new();
        for copy in gone {
            let (id, name) = (copy.spec.service_id, &copy.spec.name);
            if copy.namespace.is_system()
                || live.holds(&copy.namespace, id, name)
                || kept.iter().any(|kept| {
                    kept.namespace == copy.namespace
                        && (kept.spec.service_id == id || kept.spec.name == *name)
                })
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
        let lost = (newest.into_values()).map(|copy| Lost {
            held: held(copy),
            namespace: copy.namespace.clone(),
            service: copy.spec.name.clone(),
            service_id: copy.spec.service_id,
            server: (live.machines.iter())
                .find(|seen| seen.machine.id == copy.machine_id)
                .map_or(&copy.machine_name, |seen| &seen.machine.name)
                .clone(),
            server_id: copy.machine_id,
            server_left: !listed.contains(&copy.machine_id),
            spec: copy.spec.clone(),
        });
        Some(lost.collect())
    }
}

/// The Services no Server runs any longer, with each whose image no Server that answered has
/// held, and the Servers that may be up though `live` lacks them.
pub async fn read(client: &Client, live: &Observed) -> Found {
    let ((off, unsure), copies) = tokio::join!(judge(client, live), Copies::read(client, live));
    let Some(mut lost) = copies.lost(live, &off) else {
        return Found { lost: None, unsure };
    };
    for service in &mut lost {
        if !matches!(service.held, Some(Held::Data { .. } | Held::Preview))
            && image_gone(client, live, &service.spec).await
        {
            service.held = Some(Held::Image);
        }
    }
    Found {
        lost: Some(lost),
        unsure,
    }
}

/// Whether `spec` runs an image that comes from no registry and that no Server that answered
/// `live` holds.
pub async fn image_gone(client: &Client, live: &Observed, spec: &ResolvedServiceSpec) -> bool {
    let container = &spec.container;
    if !ployz_core::is_built_image(&container.image) && container.pull_policy != PullPolicy::Never {
        return false;
    }
    let silent = live.silent();
    let answered: Vec<_> = (live.machines.iter())
        .map(|seen| seen.machine.clone())
        .filter(|machine| !silent.contains(&machine.id))
        .collect();
    let stores = client.list_images(None, &answered).await;
    !stores.successes.iter().any(|store| {
        (answered.iter())
            .filter(|machine| machine.id == store.machine_id)
            .any(|machine| {
                let architecture = &machine.runtime.architecture;
                available_variant(&store.value.images, &container.image, architecture).is_some()
            })
    })
}

/// What a Server said when this client asked how it sees the others.
enum Asked {
    /// Its listing, or none from one that answered and couldn't say, which sees nothing down.
    Answered(Vec<MachineObservation>),
    Silent,
    /// This client has no way to ask it.
    Unasked,
}

/// Which Servers missing from `live` are off, and how the rest are seen. One is off when every
/// Server that answers sees its link to it down and no longer hears it, since a clock jump alone
/// ages a link, and it doesn't answer this client. A few
/// Servers can be cut off from the rest together, so unless this client could ask it itself,
/// at least half of the Cluster has to say so.
async fn judge(client: &Client, live: &Observed) -> (BTreeSet<MachineId>, Vec<Unsure>) {
    let silent = live.silent();
    if silent.is_empty() {
        return Default::default();
    }
    let views = ask(client, live).await;
    let answered = (views.iter())
        .filter(|asked| matches!(asked, Asked::Answered(_)))
        .count();
    let half = answered * 2 >= live.machines.len();
    let mut off = BTreeSet::new();
    let mut unsure = Vec::new();
    for (server, asked) in live.machines.iter().zip(&views) {
        let id = server.machine.id;
        if !silent.contains(&id) {
            continue;
        }
        let down = down(live, &views, id);
        let told = half || matches!(asked, Asked::Silent);
        let seen = match asked {
            Asked::Answered(_) => Seen::Up,
            Asked::Silent | Asked::Unasked if told && down => {
                off.insert(id);
                continue;
            }
            Asked::Unasked if !live.omitted.contains(&id) => Seen::Up,
            Asked::Silent | Asked::Unasked if told => Seen::Silent,
            Asked::Silent | Asked::Unasked => Seen::OutOfReach,
        };
        unsure.push(Unsure {
            server: server.machine.name.clone(),
            seen,
        });
    }
    (off, unsure)
}

/// What each Server of `live` says, in its order, when asked how it sees the others.
async fn ask(client: &Client, live: &Observed) -> Vec<Asked> {
    let silent = live.silent();
    let asked = live.machines.iter().map(|seen| async {
        let runs_known = !silent.contains(&seen.machine.id);
        let target = MachineTarget::from(&seen.machine.id);
        let call = (Call::once().to(&target)).within(Deadline::Target(observe_read_timeout()));
        let listed = client.call_shared::<op::ListMachines>(ListMachinesRequest::OMITTED, call);
        match listed.await {
            Ok(list) => Asked::Answered(list.machines),
            Err(_) if runs_known => Asked::Answered(Vec::new()),
            Err(error) if error.target_unanswered() || error.unreplied() => Asked::Silent,
            Err(error) if !error.unreached() => Asked::Answered(Vec::new()),
            Err(error) if error.retry() == Retry::Never => Asked::Unasked,
            Err(_) => Asked::Silent,
        }
    });
    futures_util::future::join_all(asked).await
}

/// Whether every other Server that answered sees its link to `id` down and no longer hears it.
fn down(live: &Observed, asked: &[Asked], id: MachineId) -> bool {
    let mut views = (live.machines.iter().zip(asked))
        .filter(|(server, _)| server.machine.id != id)
        .filter_map(|(_, asked)| match asked {
            Asked::Answered(view) => Some(view),
            Asked::Silent | Asked::Unasked => None,
        })
        .peekable();
    views.peek().is_some()
        && views.all(|view| {
            view.iter().any(|seen| {
                seen.machine.id == id
                    && seen.membership != MembershipObservation::Up
                    && matches!(seen.wireguard, Some(WireGuardObservation::Down { .. }))
            })
        })
}

/// The Servers no other Server that answers has a link to, off or only cut off. None when the
/// Servers can't be listed.
pub(crate) async fn cut_off(client: &Client) -> BTreeSet<MachineId> {
    let Ok(live) = crate::patch::read_live(&mut client.clone()).await else {
        return BTreeSet::new();
    };
    let mut silent = live.silent();
    if !silent.is_empty() {
        let asked = ask(client, &live).await;
        silent.retain(|id| down(&live, &asked, *id));
    }
    silent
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
