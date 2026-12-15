//! Volume copy inspection across Cluster members.

use futures_util::{StreamExt, stream};
use ployz_core::{
    Claim, DockerVolumeName, InspectVolumeCopyRequest, MachineId, MachineTarget, PoolRead,
    RpcErrorCode, RuntimeView, TrashId, VOLUME_FLOOR_CAPABILITY, VolumeCopy, VolumeCopyView, op,
};

use ployz_decide::volume_census::{Answer, Asked, Census, judge};

use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::failure::Failure as Error;

const INSPECTS_AT_ONCE: usize = 8;

/// What one member Server reported for the Volume, or why it didn't. A Machine the entry
/// lists only by ID goes by that ID.
#[derive(Debug)]
pub struct Seen {
    pub id: MachineId,
    pub name: String,
    pub copy: Result<Option<VolumeCopy>, Unseen>,
    /// Which Pool it read, when asked to prove and it knows how.
    pub read: Option<PoolRead>,
    /// The Volume's entries a restore pinned there, when asked to prove and it knows how.
    pub pinned: Option<Vec<TrashId>>,
}

#[derive(Debug)]
pub enum Unseen {
    /// Its copy is unknown: it did not answer, is down, or is still arriving at the entry.
    Silent(String),
    /// It holds a copy but advertises no Volume floor, so it would ignore the run's `gen`.
    Unfenced,
}

/// Refuses unless every member Server answered, and each one holding a copy runs a Ployz that
/// fences it: a copy on a Server that didn't could become a second writer.
///
/// # Errors
/// Returns `unavailable` when any member did not answer, or `unsupported` when a member
/// holding a copy lacks volume fencing.
pub fn answered(volume: &dyn std::fmt::Display, seen: &[Seen]) -> Result<(), Error> {
    let silent: Vec<String> = seen
        .iter()
        .filter_map(|seen| match &seen.copy {
            Err(Unseen::Silent(why)) => Some(format!("{} {why}", seen.name)),
            Ok(_) | Err(Unseen::Unfenced) => None,
        })
        .collect();
    if !silent.is_empty() {
        return Err(Error::unavailable(format!(
            "Restore needs every Server to answer, since a copy on one that didn't would become a second writer. {}",
            silent.join("; ")
        )));
    }
    unfenced(volume, seen)
}

fn unfenced(volume: &dyn std::fmt::Display, seen: &[Seen]) -> Result<(), Error> {
    let unfenced: Vec<&str> = seen
        .iter()
        .filter(|seen| matches!(seen.copy, Err(Unseen::Unfenced)))
        .map(|seen| seen.name.as_str())
        .collect();
    if !unfenced.is_empty() {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            format!(
                "{} {} a copy of {volume} but {} a Ployz too old for Restore; upgrade Ployz there first",
                unfenced.join(", "),
                if unfenced.len() == 1 { "holds" } else { "hold" },
                if unfenced.len() == 1 { "runs" } else { "run" },
            ),
        ));
    }
    Ok(())
}

/// Every member's copy, each proven from its own Pool: what any promote to a Writer reads.
///
/// # Errors
/// Returns `unsupported` when a member holding a copy lacks volume fencing, or
/// `unavailable` naming the first member whose answer proves nothing.
pub fn census(volume: &dyn std::fmt::Display, seen: &[Seen]) -> Result<Census, Error> {
    unfenced(volume, seen)?;
    let asked = seen
        .iter()
        .map(|seen| Asked {
            id: seen.id,
            server: seen.name.clone(),
            answer: match &seen.copy {
                Ok(copy) => Answer::View {
                    view: Box::new(VolumeCopyView {
                        copy: copy.clone(),
                        read: seen.read.clone(),
                        pinned: seen.pinned.clone(),
                    }),
                },
                Err(Unseen::Silent(why)) => Answer::Silent { why: why.clone() },
                Err(Unseen::Unfenced) => Answer::Silent {
                    why: "runs a Ployz too old for Restore".to_owned(),
                },
            },
        })
        .collect();
    judge(asked).map_err(|unproven| Error::unavailable(unproven.message(&volume.to_string())))
}

/// What every member Server in `view` reports for `docker`, sorted by name. A Server that
/// can't say is [`Unseen`], with why. With `prove`, each is asked which Pool it read and
/// what a restore pinned there.
pub async fn copies(
    client: &crate::connect::Client,
    view: &RuntimeView,
    docker: &DockerVolumeName,
    prove: bool,
) -> Vec<Seen> {
    // A Server Docker-only now may still hold a Pool it can't import, so every member answers.
    let inspects: Vec<_> = view
        .decoded_machines()
        .map(|row| seen_on(client, row, docker, prove))
        .collect();
    let mut seen: Vec<Seen> = stream::iter(inspects)
        .buffer_unordered(INSPECTS_AT_ONCE)
        .collect()
        .await;
    seen.extend(view.incomplete_machines().map(|id| Seen {
        id,
        name: id.to_string(),
        copy: Err(Unseen::Silent(
            "is still arriving at the Server this connects through".to_owned(),
        )),
        read: None,
        pinned: None,
    }));
    seen.sort_by(|a, b| a.name.cmp(&b.name));
    seen
}

/// What `observed` reports for `docker`, or why it can't say.
async fn seen_on(
    client: &crate::connect::Client,
    observed: &ployz_core::MachineRow,
    docker: &DockerVolumeName,
    prove: bool,
) -> Seen {
    let (copy, read, pinned) = if observed.invites_rpc() {
        let inspected = client
            .call_shared::<op::InspectVolumeCopy>(
                InspectVolumeCopyRequest {
                    name: docker.clone(),
                    prove,
                },
                Call::once()
                    .to(&MachineTarget::from(&observed.machine.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error);
        let unfenced = observed.machine.runtime.claim(VOLUME_FLOOR_CAPABILITY) == Claim::Lacks;
        match inspected {
            Ok(view) if unfenced && view.copy.is_some() => {
                (Err(Unseen::Unfenced), view.read, view.pinned)
            }
            Ok(view) => (Ok(view.copy), view.read, view.pinned),
            Err(error) => (
                Err(Unseen::Silent(format!(
                    "did not answer ({})",
                    error.message
                ))),
                None,
                None,
            ),
        }
    } else {
        (
            Err(Unseen::Silent("is down or hasn't joined yet".to_owned())),
            None,
            None,
        )
    };
    Seen {
        id: observed.machine.id,
        name: observed.machine.name.to_string(),
        copy,
        read,
        pinned,
    }
}
