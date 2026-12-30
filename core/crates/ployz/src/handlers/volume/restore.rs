//! `volume restore`: a new Volume made from a snapshot or a backup, and the Services that ran
//! on the old one switched onto it. A person confirms it at a terminal, and one signature by
//! this computer's key covers both. The signature is kept, and the same command run again
//! decides from what the Servers show then whether to go on with the copy it names.

use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_client::atomic_file::{OWNER_ONLY, replace};
use ployz_client::config_dir::ConfigDir;
use ployz_client::lost::{Lost, Seen, Unsure, image_gone};
use ployz_client::patch::{Beside, Deployed, PatchDeployError, Stand};
use ployz_core::authority::copy::BackupSource;
use ployz_core::authority::fill_mount::{FillMount, FillMountTerms};
use ployz_core::authority::validity::MAX_LIFETIME_MILLIS;
use ployz_core::authority::{BackupEdit, BucketPlace, NamedOrigin};
use ployz_core::authority::{CopyStep, CopyTerms, Signed, Signer, SignerKey, Timestamp};
use ployz_core::mirror::ListSnapshotsRequest;
use ployz_core::patch::{MountedVolume, Patch};
use ployz_core::{
    BirthNonce, ClusterBackups, DockerVolumeName, Hint, MachineId, MachineName, MachineTarget,
    Namespace, OperationId, PartialResult, ProvisionedVolumeMaximumBytes, RequestedServiceSpec,
    RpcError, RpcErrorCode, SnapshotGuid, StorageCapacity, VolumeBirth, VolumeInventory,
    VolumeName, VolumeOrigin, op,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::super::authoring::{Authoring, acting_as_agent};
use super::super::deploy::lost;
use super::super::{backup, joined, place};
use super::located::named;
use super::switch::{self, Held, Switching};
use crate::cli::{Rerun, base, positional, value};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::{Error, cancellation_on_ctrl_c, leaf_matches, runtime};
use crate::ui::{self, Answer, Done};

pub(in crate::handlers) fn command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Run a Service on a copy of its Volume from a snapshot or backup",
    ))
    .long_about(
        "Make a new Volume from a snapshot or a backup and switch the Service to it. The old \
             Volume stays as it is. A person confirms it at a terminal. If it stops partway, run \
             the same command again to carry on. When the Service ran only on a Server that is \
             gone, a backup starts it on another one.",
    )
    .arg(positional("volume", true).help("The Volume the copy was taken of"))
    .arg(
        value("from", None)
            .value_name("COPY")
            .required(true)
            .help("A snapshot from `ployz volume snapshots`, or a backup from `ployz backup list`"),
    )
    .arg(switch::service_flag().help(
        "The Service to switch, when it isn't on this Volume now [default: every Service on it]",
    ))
    .arg(
        value("server", None)
            .value_name("SERVER")
            .help("The Server to run it on, when the one it ran on is gone"),
    )
}

/// The copy `--from` names, and the Server that makes a Volume of it.
struct Point {
    machine: MachineId,
    guid: SnapshotGuid,
    taken_at: Timestamp,
    /// Where its data began; none for data from before Ployz recorded that.
    origin: Option<VolumeOrigin>,
    backup: Option<BackupSource>,
    /// The size limit of the Volume it was taken of, so everything in it fits.
    size: ProvisionedVolumeMaximumBytes,
    /// Whether nothing left says which Volume a backup is of.
    unproven: bool,
}

pub(in crate::handlers) fn run(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let volume = named(matches, "volume")?;
    let from = crate::handlers::required(matches, "from")?;
    let service = matches.get_one::<String>("service").cloned();
    let onto = matches.get_one::<String>("server").map(String::as_str);
    runtime()?.block_on(async {
        let mut authoring = Authoring::open_with_lost(root).await?;
        let namespace = authoring.namespace.clone();
        let source = namespace.volume_name(&switch::logical(&volume));
        let cluster = authoring.client.clone().confirm_entry().await?;
        let cluster =
            (cluster.and_then(ployz_core::Sealing::held_key)).ok_or(PatchDeployError::NoCluster)?;
        let kept = Kept::new(&authoring.config, &cluster, &source, &from);
        let mut begun = kept.read();
        let mut services = match &service {
            Some(typed) => vec![Switching::typed(&authoring, typed)?.began(&authoring)?],
            None => on(&authoring, |mounted| {
                mounted.name.as_str() == volume.as_str()
                    || (begun.as_ref()).is_some_and(|begun| begun.copy.birth == mounted.birth)
            })?,
        };
        if services.is_empty() {
            return Err(nobody_on(root, &authoring, &volume));
        }
        let (listed, stored) = tokio::join!(
            (authoring.client).list_volumes(&authoring.live.machines),
            (authoring.client).inspect_storage(&authoring.live.machines),
        );
        let mut keeps = None;
        if let Some(copy) = begun.as_ref().map(|begun| begun.copy.clone()) {
            let into = &copy.birth.name;
            let live = &authoring.live;
            let stand = |switching: &Switching| live.stand(&namespace, switching.id, &copy.birth);
            let stands: Vec<_> = services.iter().map(stand).collect();
            let wrote = match live.answered(copy.machine) {
                true => wrote(&listed, copy.machine, &copy.into),
                false if unsure(&authoring, copy.machine) => Wrote::Unread,
                false => Wrote::Gone,
            };
            match next(&stands, wrote) {
                Next::Done => {
                    return Ok(out.done(
                        &json!({ "volume": volume, "from": from, "into": into }),
                        format!("Already switched {} to {into}.", names(&services)),
                    )?);
                }
                Next::CantTell => {
                    let server = server(&authoring, copy.machine);
                    return Err(Error::unavailable(format!(
                        "{server} isn't answering, so the last restore can't be checked. Nothing changed."
                    ))
                    .hint(Rerun::again(root)));
                }
                Next::Fresh => begun = begun.filter(|_| wrote == Wrote::Gone),
                Next::CarryOn => {
                    services.retain(|switching| stand(switching) != Stand::Switched);
                    keeps = (wrote == Wrote::Maybe).then(|| into.clone());
                    for switching in &mut services {
                        let on_it = switching.on.volume.birth == copy.birth;
                        if on_it && stand(switching) == Stand::Down {
                            return Err(switching.not_in_service(root, &authoring)?);
                        }
                        if on_it {
                            switching.came_from(&volume);
                        }
                    }
                }
            }
        }
        let Some(first) = services.first() else {
            return Err(nobody_on(root, &authoring, &volume));
        };
        let old = &first.on.volume.name;
        let kept_old = switch::held(&listed, &namespace.volume_name(old)).is_some();
        let home = match first.lost.is_some() {
            true => Some(left(&authoring, &listed, &services, (&from, onto)).await?),
            false => home(&authoring, &listed, &services),
        };
        let point = point(
            &mut authoring,
            &listed,
            (&volume, &source),
            (&from, &services, home, begun.as_ref()),
        )
        .await?;
        let server = server(&authoring, point.machine);
        if onto.is_some_and(|onto| onto != server && onto != point.machine.as_str()) {
            return Err(Error::conflict(format!(
                "{} runs on {server}, so the copy goes there too. Leave out --server. Nothing changed.",
                names(&services)
            )));
        }
        let lost_mounts = |name: &DockerVolumeName| {
            (authoring.lost.iter().flatten())
                .flat_map(|lost| switch::mounted(&lost.spec.to_requested()))
                .any(|mounted| mounted.volume.name == *name)
        };
        let (into, birth) = new_volume(begun.as_ref(), (&namespace, &volume), &point, |name| {
            let docker = namespace.volume_name(name);
            taken(&listed, &stored, &docker) || lost_mounts(name)
        })?;
        let begun = begun.filter(|begun| begun.copy.birth == birth);
        let chosen = old_bucket(&mut authoring, point.origin.as_ref()).await;
        let patch = switch::patch(&namespace, &services, (&into, point.size, &birth));
        let (issued_at, expires_at) = window();
        let terms = CopyTerms {
            cluster,
            namespace: namespace.clone(),
            machine: point.machine,
            source,
            source_birth: None,
            point: point.guid,
            taken_at: point.taken_at,
            into: namespace.volume_name(&into),
            birth: birth.clone(),
            backup: point.backup,
            origin: point.origin,
            operation: OperationId::random(),
            issued_at,
            expires_at,
        };
        let beside = Beside {
            returning: (services.iter())
                .filter_map(|switching| Some(switching.lost.as_ref()?.spec.clone()))
                .collect(),
            ..Beside::default()
        };
        let client = &mut authoring.client;
        let (terms, _) = ployz_client::patch::fill_terms(client, &patch, terms, &beside)
            .await
            .map_err(|error| switch::refused(root, error))?;
        let lines = match &first.lost {
            Some(lost) => {
                let returning = terms.specs.iter().filter_map(|spec| {
                    let of = |switching: &&Switching| switching.service == spec.name;
                    Some((services.iter().find(of)?.id, spec.clone()))
                });
                lost::review(&authoring, returning);
                says_lost(&names(&services), &volume, lost, point.taken_at, &server)
            }
            None => says(&names(&services), &volume, kept_old.then_some(old), point.taken_at, &server),
        };
        for line in lines {
            ui::note(line);
        }
        if let Some(into) = keeps {
            ui::note(format!(
                "This carries on with {into} from the last restore, and keeps anything written to it."
            ));
        }
        if point.unproven {
            ui::note(format!(
                "Nothing shows whether this backup is of {volume}. Check it with ployz backup list."
            ));
        }
        person_only(ui::unasked(), acting_as_agent())
            .map_err(|error| error.hint(Rerun::again(root)))?;
        ui::confirm(
            &format!("Restore {volume}?"),
            |_| person_refusal(),
            "Nothing changed.",
        )?;
        let signer = switch::signer(&authoring)?;
        let kept_up = match chosen {
            Ok(Some((bucket, listed))) => {
                let label = backup::label(&listed, &bucket);
                let edit = BackupEdit::Volumes {
                    volumes: vec![NamedOrigin {
                        volume: VolumeOrigin::of(&birth).map_err(Error::command)?,
                        namespace: namespace.clone(),
                        name: into.to_string(),
                    }],
                    bucket: Some(bucket),
                };
                match backup::change(&mut authoring.client, &signer, &listed, edit).await {
                    Ok(_) => Some(label),
                    Err(error) => {
                        ui::warn(format!(
                            "{into} has no backup yet: {error} Once it runs, add one: ployz backup add {into}"
                        ));
                        None
                    }
                }
            }
            Ok(None) => None,
            Err(error) => {
                ui::warn(format!(
                    "Couldn't read whether {volume} is backed up: {error} If it is, add a backup to {into} once it runs: ployz backup add {into}"
                ));
                None
            }
        };
        ui::note(format!("Copying {volume} into {into}."));
        let signing = (&signer, begun);
        let cancellation = cancellation_on_ctrl_c();
        let with = (&kept, &cancellation);
        let deployed =
            fill_and_switch(root, &mut authoring, (&patch, &beside, terms), signing, with).await?;
        let stopped = cancellation.is_cancelled();
        let onto = (&services[..], &birth, point.machine);
        let short =
            switch::unfinished(root, &mut authoring, deployed.as_ref(), onto, stopped).await;
        let undo = (services.iter())
            .filter(|_| kept_old)
            .map(|switching| switching.undo(root))
            .collect::<Result<Vec<_>, _>>()?;
        let answer = json!({
            "volume": volume,
            "from": from,
            "into": into,
            "undo": short.is_none().then_some(&undo),
            "server": server,
            "services": services.iter().map(|switching| &switching.service).collect::<Vec<_>>(),
            "outcome": deployed.as_ref().map(|deployed| &deployed.outcome),
        });
        if let Some(error) = short {
            return Err(out.failed_after(answer, error));
        }
        let services = names(&services);
        let mut said = match kept_old {
            true => format!("Switched {services} to {into}. {old} is kept."),
            false => format!("Started {services} on {server}, on {into}."),
        };
        if let Some(bucket) = &kept_up {
            said.push_str(&format!(" {into} is backed up to {bucket} from now on."));
        }
        let done = out.done(&answer, said)?;
        for undo in undo {
            ui::hint(&Hint::Undo(undo));
        }
        Ok(done)
    })
}

async fn old_bucket(
    authoring: &mut Authoring,
    origin: Option<&VolumeOrigin>,
) -> Result<Option<(BucketPlace, ClusterBackups)>, Error> {
    let Some(origin) = origin else {
        return Ok(None);
    };
    let listed = backup::standing(&mut authoring.client, "ployz volume restore").await?;
    let bucket = (listed.backed_up.iter())
        .find(|backed_up| backed_up.of.volume == *origin)
        .map(|backed_up| backed_up.bucket.clone());
    Ok(bucket.map(|bucket| (bucket, listed)))
}

/// What the same restore run again does with the copy the last run began.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Next {
    /// Every Service is in service on it.
    Done,
    /// Go on with it, keeping what was written to it.
    CarryOn,
    /// Make another beside it: every Service is back on its old Volume, and one may have
    /// written to it, or its Server is gone.
    Fresh,
    CantTell,
}

/// Whether a Service may have written to a copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Wrote {
    No,
    Maybe,
    /// Its Server didn't answer.
    Unread,
    /// Its Server is off or left, and what was written to it with it.
    Gone,
}

fn next(stands: &[Stand], wrote: Wrote) -> Next {
    let every = |stand| stands.iter().all(|at| *at == stand);
    match wrote {
        _ if every(Stand::Switched) => Next::Done,
        Wrote::Unread => Next::CantTell,
        Wrote::Gone => Next::Fresh,
        Wrote::Maybe if every(Stand::Back) => Next::Fresh,
        Wrote::Maybe | Wrote::No => Next::CarryOn,
    }
}

/// Each Service that mounts a Volume `is` accepts, as before a switch cut short: they all
/// move, since what one of them wrote to the old copy the others would no longer see. When none
/// runs, those only a Server that is gone ran.
fn on(authoring: &Authoring, is: impl Fn(&MountedVolume) -> bool) -> Result<Vec<Switching>, Error> {
    let path_of = |spec: &RequestedServiceSpec| {
        let mounted = (switch::mounted(spec).into_iter()).find(|mounted| is(&mounted.volume))?;
        mounted.at.into_iter().next()
    };
    let base = authoring.base();
    let running: Vec<_> = (base.services())
        .filter_map(|(id, service, specs)| {
            let held = (authoring.live).handed_off(&authoring.namespace, id);
            let spec = held.or(specs.first())?.to_requested();
            let at = path_of(&spec)?;
            Some(Switching::at((id, service), &spec, Some(&at)))
        })
        .collect::<Result<_, _>>()?;
    if !running.is_empty() {
        return Ok(running);
    }
    (authoring.lost.iter().flatten())
        .filter_map(|lost| {
            let at = path_of(&lost.spec.to_requested())?;
            Some(Switching::lost(lost, Some(&at)))
        })
        .collect()
}

fn server(authoring: &Authoring, id: MachineId) -> String {
    (authoring.live.machines.iter())
        .find(|machine| machine.machine.id == id)
        .map_or_else(|| id.to_string(), |found| found.machine.name.to_string())
}

/// Whether Server `id`, which didn't answer, may still be up.
fn unsure(authoring: &Authoring, id: MachineId) -> bool {
    let server = server(authoring, id);
    (authoring.unsure.iter()).any(|unsure| unsure.server.as_str() == server)
}

fn nobody_on(root: &ArgMatches, authoring: &Authoring, volume: &VolumeName) -> Error {
    if !authoring.unsure.is_empty() {
        return may_still_run(root, &authoring.unsure, volume);
    }
    let base = authoring.base();
    Error::choice_required(format!(
        "No Service in {} runs on {volume}. Name the one to switch with --service.",
        authoring.namespace
    ))
    .hint(Hint::Valid(
        base.services()
            .map(|(_, service, _)| service.to_string())
            .collect(),
    ))
}

/// Why nothing starts while a Server that may only be cut off could still run it.
fn may_still_run(root: &ArgMatches, unsure: &[Unsure], volume: &VolumeName) -> Error {
    let servers: Vec<_> = unsure.iter().map(|unsure| &unsure.server).collect();
    let said = format!(
        "The Service on {volume} may still run on {}, which Ployz can't check now. Nothing changed.",
        joined(&servers)
    );
    match unsure.iter().all(|unsure| unsure.seen == Seen::Silent) {
        true => Error::unavailable(format!(
            "{said} If it's off, run this again in about 5 minutes."
        ))
        .hint(Rerun::again(root)),
        false => Error::unavailable(said),
    }
}

/// Find the copy `from` names: a backup by its digest, else a snapshot on the Server that
/// writes the Volume.
async fn point(
    authoring: &mut Authoring,
    listed: &PartialResult<VolumeInventory, RpcError>,
    (volume, source): (&VolumeName, &DockerVolumeName),
    (from, services, home, begun): (&str, &[Switching], Option<MachineId>, Option<&Begun>),
) -> Result<Point, Error> {
    let source_held = switch::held(listed, source);
    if is_backup(from) {
        let backups = backup::listed(&mut authoring.client, "ployz volume restore").await?;
        let home = home.ok_or_else(|| {
            Error::unavailable(format!(
                "The Server that runs {} isn't answering. Nothing changed.",
                names(services)
            ))
        })?;
        let source = origin((volume, begun), services, source_held.as_ref());
        let point = backed_up(&backups, from, volume, home, source.as_ref())?;
        let named_otherwise = (listed.successes.iter())
            .flat_map(|listing| &listing.value.incarnations)
            .filter_map(|held| held.birth.as_ref())
            .any(|birth| VolumeOrigin::of(birth).ok() == point.origin);
        return match point.unproven && named_otherwise {
            true => Err(of_another(volume)),
            false => Ok(point),
        };
    }
    let missing = || {
        Error::not_found(format!("{volume} has no snapshot {from}."))
            .hint(Hint::Inspect(format!("ployz volume snapshots {volume}")))
    };
    let held = source_held.ok_or_else(missing)?;
    let snapshots = (authoring.client)
        .call_shared::<op::ListSnapshots>(
            ListSnapshotsRequest {
                name: source.clone(),
            },
            Call::once()
                .to(&MachineTarget::from(&held.on))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)?;
    let snapshot = (snapshots.snapshots.into_iter())
        .find(|listed| listed.snapshot == from)
        .ok_or_else(missing)?;
    Ok(Point {
        machine: held.on,
        guid: snapshot.guid,
        taken_at: at(snapshot.created_unix_seconds.unsigned_abs())?,
        origin: origin((volume, begun), services, Some(&held)),
        backup: None,
        size: held.size,
        unproven: false,
    })
}

/// Whether `--from` names a backup, by its digest in either case, and not a snapshot.
fn is_backup(from: &str) -> bool {
    from.len() == 64 && from.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The Server left to run `services`, which only one that is gone ran: the one `--server`
/// names, or the only one that can.
async fn left(
    authoring: &Authoring,
    listed: &PartialResult<VolumeInventory, RpcError>,
    services: &[Switching],
    (from, server): (&str, Option<&str>),
) -> Result<MachineId, Error> {
    for lost in services
        .iter()
        .filter_map(|switching| switching.lost.as_ref())
    {
        returns(lost, from)?;
        if image_gone(&authoring.client, &authoring.live, &lost.spec).await {
            return Err(Error::conflict(format!(
                "Nothing changed. Only {} had the image {} runs, so it can't start on another Server.",
                lost.server, lost.service
            )));
        }
    }
    let answered: Vec<_> = (authoring.live.machines.iter())
        .map(|seen| &seen.machine)
        .filter(|machine| machine.accepts_services)
        .filter(|machine| (listed.successes.iter()).any(|listing| listing.machine_id == machine.id))
        .map(|machine| (&machine.name, machine.id))
        .collect();
    chosen(&answered, &names(services), server)
}

/// Whether a restore from `from` brings back all the data `lost` had.
fn returns(lost: &Lost, from: &str) -> Result<(), Error> {
    if lost::restorable(lost).is_none() {
        let why = lost::why_held(lost);
        return Err(Error::conflict(format!("Nothing changed. {why}")));
    }
    if !is_backup(from) {
        return Err(Error::conflict(format!(
            "{}'s snapshots are on {}, {}. Restore a backup instead. Nothing changed.",
            lost.service,
            lost.server,
            lost::gone(lost.server_left)
        ))
        .hint(Hint::Inspect("ployz backup list".into())));
    }
    Ok(())
}

/// The one of `answered` that `services` start on.
fn chosen(
    answered: &[(&MachineName, MachineId)],
    services: &str,
    typed: Option<&str>,
) -> Result<MachineId, Error> {
    let names = || Hint::Valid(answered.iter().map(|(name, _)| name.to_string()).collect());
    match (typed, answered) {
        (_, []) => Err(Error::unavailable(
            "No Server that answers takes Services. Nothing changed.",
        )),
        (Some(typed), _) => (answered.iter())
            .find(|(name, id)| name.as_str() == typed || id.as_str() == typed)
            .map(|(_, id)| *id)
            .ok_or_else(|| {
                Error::not_found(format!(
                    "{services} can't start on {typed}: no Server of that name answers and takes Services. Nothing changed."
                ))
                .hint(names())
            }),
        (None, [(_, only)]) => Ok(*only),
        (None, _) => Err(Error::choice_required(format!(
            "Name the Server to start {services} on with --server."
        ))
        .hint(names())),
    }
}

/// The Server a backup is restored on: where the Service's Volume is now, or else the one
/// Server the Service has a copy on, as when that Volume's data is gone.
fn home(
    authoring: &Authoring,
    listed: &PartialResult<VolumeInventory, RpcError>,
    services: &[Switching],
) -> Option<MachineId> {
    let first = services.first()?;
    let docker = (authoring.namespace).volume_name(&first.on.volume.name);
    if let Some(held) = switch::held(listed, &docker) {
        return Some(held.on);
    }
    let on = authoring.live.runs_on(&authoring.namespace, first.id);
    on.first().copied().filter(|_| on.len() == 1)
}

/// Where the data in `volume` began, by the restore of it that `begun` carries on, the Service
/// that runs on it or its Server's record.
fn origin(
    (volume, begun): (&VolumeName, Option<&Begun>),
    services: &[Switching],
    held: Option<&Held>,
) -> Option<VolumeOrigin> {
    if let Some(begun) = begun {
        return Some(begun.copy.origin);
    }
    let mounted = (services.iter())
        .map(|switching| &switching.on.volume)
        .find(|mounted| mounted.name.as_str() == volume.as_str())
        .map(|mounted| &mounted.birth);
    VolumeOrigin::of(mounted.or_else(|| held?.birth.as_ref())?).ok()
}

/// The backup whose digest is `digest`, restored on `home`'s Server. One of another Volume is
/// refused when `volume`'s own data still says which it is.
fn backed_up(
    listed: &ClusterBackups,
    digest: &str,
    volume: &VolumeName,
    home: MachineId,
    source: Option<&VolumeOrigin>,
) -> Result<Point, Error> {
    let (record, of, found) = backup::read(listed)
        .flat_map(|(_, held)| held.volumes.iter().map(move |of| (held.record, of)))
        .flat_map(|(record, of)| (of.backups.iter()).map(move |backup| (record, of.volume, backup)))
        .find(|(_, _, backup)| backup.manifest.to_string() == digest.to_ascii_lowercase())
        .ok_or_else(|| match backup::unread(listed).next() {
            Some((place, why)) => Error::unavailable(format!(
                "No bucket Ployz could read holds backup {digest}. {} couldn't be read: {why}",
                backup::label(listed, place)
            )),
            None => Error::not_found(format!("No bucket holds a backup {digest}."))
                .hint(Hint::Inspect("ployz backup list".into())),
        })?;
    if source.is_some_and(|source| *source != of) {
        return Err(of_another(volume));
    }
    Ok(Point {
        machine: home,
        guid: found.guid,
        taken_at: at(found.snapped)?,
        origin: Some(of),
        backup: Some(BackupSource {
            manifest: found.manifest,
            record,
        }),
        size: ProvisionedVolumeMaximumBytes::try_from(found.bound).map_err(Error::command)?,
        unproven: source.is_none(),
    })
}

fn of_another(volume: &VolumeName) -> Error {
    Error::conflict(format!(
        "That backup is of another Volume, not {volume}. Nothing changed."
    ))
    .hint(Hint::Inspect("ployz backup list".into()))
}

fn at(seconds: u64) -> Result<Timestamp, Error> {
    Timestamp::from_millis(seconds.saturating_mul(1000)).map_err(Error::command)
}

/// The Volume the copy goes into: the one an earlier run began, so its data isn't copied
/// twice, else a new one. One begun on another Server keeps its name, as that Server may be off.
fn new_volume(
    begun: Option<&Begun>,
    (namespace, volume): (&Namespace, &VolumeName),
    point: &Point,
    held: impl Fn(&DockerVolumeName) -> bool,
) -> Result<(DockerVolumeName, VolumeBirth), Error> {
    if let Some(begun) = begun.filter(|begun| begun.copy.machine == point.machine) {
        let birth = begun.copy.birth.clone();
        return Ok((DockerVolumeName::parse(&birth.name)?, birth));
    }
    let name = unused(volume, point.taken_at, |name| {
        held(name) || begun.is_some_and(|begun| begun.copy.birth.name == name.as_str())
    })?;
    let birth = VolumeBirth {
        namespace: namespace.clone(),
        name: name.to_string(),
        made_at: Timestamp::now(),
        nonce: BirthNonce::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
        adopts: None,
        first_on: Some(point.machine),
        restored: true,
    };
    Ok((name, birth))
}

/// Whether a Server holds a copy named `docker`. One no Service has run on yet, as when its
/// restore stopped partway, is only in what the Server's storage lists.
fn taken(
    listed: &PartialResult<VolumeInventory, RpcError>,
    stored: &PartialResult<StorageCapacity, RpcError>,
    docker: &DockerVolumeName,
) -> bool {
    (listed.successes.iter())
        .flat_map(|listing| &listing.value.volumes)
        .any(|volume| volume.id.name == *docker)
        || (stored.successes.iter())
            .flat_map(|stored| stored.value.roles())
            .any(|(name, _)| name == docker)
}

/// Whether a Service may have written to the copy `docker` on `machine`. A Server lists a
/// copy a restore made once a Container is made on it, and not before.
fn wrote(
    listed: &PartialResult<VolumeInventory, RpcError>,
    machine: MachineId,
    docker: &DockerVolumeName,
) -> Wrote {
    let Some(listing) = (listed.successes.iter()).find(|listing| listing.machine_id == machine)
    else {
        return Wrote::Unread;
    };
    let failed = listing.value.failures.iter().map(|failure| &failure.id);
    let mut ids = (listing.value.volumes.iter())
        .map(|volume| &volume.id)
        .chain(failed);
    match ids.any(|id| id.name == *docker) {
        true => Wrote::Maybe,
        false => Wrote::No,
    }
}

/// The new Volume's name: the old one, cut to fit and without the time an earlier restore gave
/// it, and when the copy was taken, and a number after it when a Server holds one of that name.
fn unused(
    volume: &VolumeName,
    taken_at: Timestamp,
    held: impl Fn(&DockerVolumeName) -> bool,
) -> Result<DockerVolumeName, Error> {
    let stamp: String = (taken_at.utc().chars())
        .filter(char::is_ascii_digit)
        .collect();
    let (day, time) = stamp.split_at(8);
    let base = unstamped(volume.as_str());
    let named = |after: String| {
        let room = base.len().min(MAX_NAME - after.len());
        let base = base.get(..room).unwrap_or(base).trim_end_matches('-');
        VolumeName::parse(format!("{base}{after}"))
    };
    let mut name = named(format!("-{day}-{time}"))?;
    let mut next = 2;
    while held(&switch::logical(&name)) {
        name = named(format!("-{day}-{time}-{next}"))?;
        next += 1;
    }
    Ok(switch::logical(&name))
}

/// The most characters a [`VolumeName`] takes.
const MAX_NAME: usize = 63;

/// `volume` without the time, and the number after it, that [`unused`] gave a restored one.
fn unstamped(volume: &str) -> &str {
    let digits =
        |part: &str, count| part.len() == count && part.bytes().all(|b| b.is_ascii_digit());
    let stamped = |name: &'_ str| {
        let mut parts = name.rsplitn(3, '-');
        let (time, day) = (parts.next()?, parts.next()?);
        let base = parts.next().filter(|base| !base.is_empty())?;
        (digits(time, 6) && digits(day, 8)).then_some(base.len())
    };
    let numbered = (volume.rsplit_once('-'))
        .filter(|(_, number)| number.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|(name, _)| stamped(name));
    (stamped(volume).or(numbered)).map_or(volume, |end| volume.get(..end).unwrap_or(volume))
}

/// What a person confirms: what runs on which copy, where, and what isn't in it but stays in
/// `old`, when a Server still holds that.
fn says(
    services: &str,
    volume: &VolumeName,
    old: Option<&DockerVolumeName>,
    taken_at: Timestamp,
    server: &str,
) -> Vec<String> {
    let taken = taken_at.day_and_time(Timestamp::now());
    let mut lines = vec![format!(
        "{services} will run on a copy of {volume} from {taken}, on {server}."
    )];
    if let Some(old) = old {
        lines.push(format!(
            "Once the copy is made, the switch stops {services} briefly."
        ));
        lines.push(match old.as_str() == volume.as_str() {
            true => format!("Anything written since {taken} stays in {old}."),
            false => format!("What {services} has now stays in {old}."),
        });
    }
    lines
}

/// [`says`] for Services only a Server that is gone ran. Nothing can stop them there, so one
/// that comes back runs them on the old data beside the restored ones.
fn says_lost(
    services: &str,
    volume: &VolumeName,
    lost: &Lost,
    taken_at: Timestamp,
    server: &str,
) -> Vec<String> {
    let taken = taken_at.day_and_time(Timestamp::now());
    let old = &lost.server;
    let gone = lost::gone(lost.server_left);
    let mut lines = vec![
        format!("{services} will run on a copy of {volume} from {taken}, on {server}."),
        format!("Anything written since {taken} is only on {old}, {gone}."),
    ];
    if !lost.server_left {
        lines.push(format!(
            "If {old} comes back, it runs {services} on the old data too, and apps may write to either one. Run ployz deploy then to stop the old one."
        ));
    }
    lines
}

fn names(services: &[Switching]) -> String {
    let names: Vec<_> = (services.iter())
        .map(|switching| &switching.service)
        .collect();
    joined(&names)
}

/// Only a person at a terminal restores: an agent or CI gets as far as what it would do.
fn person_only(unasked: Option<ui::Unasked>, agent: bool) -> Result<(), Error> {
    match unasked.is_some() || agent {
        true => Err(person_refusal()),
        false => Ok(()),
    }
}

fn person_refusal() -> Error {
    Error::from(RpcError::approval_required(
        "Restoring a Volume needs a person's yes at a terminal. Nothing changed.",
    ))
}

fn window() -> (Timestamp, Timestamp) {
    let now = Timestamp::now();
    (now, now.plus(MAX_LIFETIME_MILLIS))
}

/// Fill the new Volume and switch, under a signature kept before a Server sees it. A Server
/// that refused a copy refuses it for good, so that one is forgotten and the next run makes
/// another.
async fn fill_and_switch(
    root: &ArgMatches,
    authoring: &mut Authoring,
    (patch, beside, mut terms): (&Patch, &Beside, FillMountTerms),
    (signer, mut begun): (&Signer, Option<Begun>),
    (kept, cancellation): (&Kept, &CancellationToken),
) -> Result<Option<Deployed>, Error> {
    if terms.specs.is_empty() {
        return Ok(None);
    }
    let mut put_back = false;
    loop {
        (terms.copy.issued_at, terms.copy.expires_at) = window();
        let again = begun.is_some();
        let signed = sign(&terms, signer, begun.take())?;
        let began = Begun {
            copy: signed.copy.clone(),
            step: signed.step.clone(),
        };
        kept.write(&began)?;
        let (progress, events) = tokio::sync::mpsc::unbounded_channel();
        let deploying = ployz_client::patch::fill_and_deploy(
            &mut authoring.client,
            (patch, beside),
            &signed,
            cancellation,
            Some(progress),
        );
        let (deployed, ()) = tokio::join!(deploying, switch::telling(events));
        let error = match deployed {
            Ok(deployed) if !put_back && switch::only_put_back(deployed.as_ref()) => {
                put_back = true;
                begun = Some(began);
                continue;
            }
            Ok(deployed) => return Ok(deployed),
            Err(error) => error,
        };
        if cancellation.is_cancelled() {
            return Err(Error::unavailable(
                "Stopped before the switch. Run it again to carry on with the same copy.",
            )
            .hint(Rerun::again(root)));
        }
        let refused = matches!(&error, PatchDeployError::Fill { source, .. }
            if source.code != RpcErrorCode::Unavailable);
        if again && refused {
            continue;
        }
        if refused {
            kept.forget();
        }
        return Err(switch::refused(root, error).hint(Rerun::again(root)));
    }
}

/// Sign `terms`. A copy an earlier run `begun` goes on under its own step, since its Server
/// knows it by that. What the Services run is signed again: while a Server is silent, the others
/// start nothing under a version that ran before.
fn sign(terms: &FillMountTerms, signer: &Signer, begun: Option<Begun>) -> Result<FillMount, Error> {
    let draft = (terms.draft(SignerKey::from(signer.public()))).map_err(Error::command)?;
    let bundle = Signed::sign(&draft.bundle, signer).map_err(Error::command)?;
    let signed = draft.signed(&bundle).map_err(Error::command)?;
    Ok(match begun {
        Some(Begun { copy, step }) => FillMount {
            copy,
            step,
            ..signed
        },
        None => signed,
    })
}

/// What a restore signed, on this computer until the same one makes another copy. It holds no
/// secret: a Server takes the copy once, and each version names the whole spec it starts.
struct Kept(PathBuf);

#[derive(Serialize, Deserialize)]
struct Begun {
    copy: CopyStep,
    step: Signed<CopyStep>,
}

impl Kept {
    fn new(
        config: &Path,
        cluster: &ployz_core::SealingPublicKey,
        source: &DockerVolumeName,
        from: &str,
    ) -> Self {
        let from = match is_backup(from) {
            true => from.to_ascii_lowercase(),
            false => from.to_owned(),
        };
        let name = hex::encode(Sha256::digest(format!("{source}@{from}")));
        Self(
            (ConfigDir::new(config).pending_steps())
                .join(hex::encode(cluster.as_bytes()))
                .join(format!("{name}.json")),
        )
    }

    /// What an earlier run of the same command signed. An unreadable one is none: a new
    /// signature then makes a new copy.
    fn read(&self) -> Option<Begun> {
        serde_json::from_slice(&std::fs::read(&self.0).ok()?).ok()
    }

    fn write(&self, begun: &Begun) -> Result<(), Error> {
        let contents = serde_json::to_vec(begun).map_err(Error::command)?;
        replace(&self.0, &contents, OWNER_ONLY)
            .map_err(|error| Error::from(std::io::Error::from(error)))
    }

    fn forget(&self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
