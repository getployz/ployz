//! Cluster-wide proof checks before promoting a pinned Trash restore.

use ployz_core::{DockerVolumeName, MachineId, PoolRead, RuntimeView, TrashId};

use super::restore::{Seen, answered};
use crate::failure::Failure as Error;

/// Refuses unless every member of `view` answered, the view lists this Server `here`, and
/// each member proved from the Pool it knows is its own, healthy, that it holds no copy of
/// `name` and no entry of it a restore pinned, besides `id` here: the pinned root then
/// can't become a second writer. An answer without that proof, from a Ployz that doesn't
/// know how, proves nothing.
///
/// # Errors
/// Returns `unavailable` when any member did not answer or could not prove its Pool state,
/// or `conflict` when another copy or pinned restore of `name` exists.
pub fn proven(
    name: &DockerVolumeName,
    id: TrashId,
    here: MachineId,
    replacing: bool,
    view: &RuntimeView,
    seen: &[Seen],
) -> Result<(), Error> {
    answered(name, seen)?;
    let members_answered = view
        .machines()
        .all(|row| seen.iter().any(|seen| seen.id == row.machine.id));
    let listed = view.decoded_machines().any(|row| row.machine.id == here);
    if !members_answered || !listed || view.incomplete_machines().next().is_some() {
        return Err(Error::unavailable(
            "Restore needs every Server of the Cluster to answer, and they aren't all known yet. \
             Try again.",
        ));
    }
    let holding: Vec<&str> = seen
        .iter()
        .filter(|seen| matches!(seen.copy, Ok(Some(_))) && !(replacing && seen.id == here))
        .map(|seen| seen.name.as_str())
        .collect();
    let only_here = seen
        .iter()
        .all(|seen| seen.id == here || !matches!(seen.copy, Ok(Some(_))));
    if let [server] = holding[..]
        && only_here
    {
        return Err(Error::conflict(format!(
            "Volume {name} has a copy on {server}, so this data would come back as a second copy. To put it back in place of that copy, run this again with --replace."
        )));
    }
    if !holding.is_empty() {
        return Err(Error::conflict(format!(
            "Volume {name} has a copy on {}, so this data would come back as a second copy.",
            holding.join(", ")
        )));
    }
    for seen in seen {
        let unproven = |why: &str| {
            Err(Error::unavailable(format!(
                "{} can't show that it holds no copy of {name}, since {why}.",
                seen.name
            )))
        };
        let older = || {
            Err(Error::unavailable(format!(
                "{} runs a Ployz too old to show that it holds no copy of {name}. Upgrade Ployz \
                 there first.",
                seen.name
            )))
        };
        match &seen.read {
            None | Some(PoolRead::Unknown) => return older(),
            Some(PoolRead::Unproven { why }) => return unproven(why),
            Some(PoolRead::Pool {
                name: pool, health, ..
            }) if health != "ONLINE" => {
                return unproven(&format!("its Pool {pool} is {health}"));
            }
            Some(PoolRead::Pool { .. } | PoolRead::Unheld) => {}
        }
        let Some(pinned) = &seen.pinned else {
            return older();
        };
        if let Some(other) = pinned
            .iter()
            .find(|pinned| !(seen.id == here && **pinned == id))
        {
            return Err(Error::conflict(format!(
                "Volume {name} is also being restored on {} from Trash entry {other}. Pick the \
                 one to keep, and delete the other with `sudo ployz volume trash empty ID` on \
                 its Server.",
                seen.name
            )));
        }
        // This Server must still show the pin it just took, in the Pool it proves from: an
        // answer from another Pool, or none, says nothing about the one the promote lands in.
        if seen.id == here
            && (!matches!(seen.read, Some(PoolRead::Pool { .. })) || pinned.as_slice() != [id])
        {
            return Err(Error::unavailable(format!(
                "{} no longer shows {id} pinned in its own Pool. Run the restore again.",
                seen.name
            )));
        }
    }
    Ok(())
}
