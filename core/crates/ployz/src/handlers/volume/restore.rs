//! `volume restore`: a new Volume made from a snapshot or a backup, and the Services that ran
//! on the old one switched onto it. A person confirms it at a terminal, and one signature by
//! this computer's key covers both. The signature is kept until the switch is done, so the
//! same command after a crash goes on with the copy it began.

use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_client::atomic_file::{OWNER_ONLY, replace};
use ployz_client::config_dir::ConfigDir;
use ployz_client::patch::{Deployed, PatchDeployError};
use ployz_core::authority::copy::BackupSource;
use ployz_core::authority::fill_mount::{FillMount, FillMountTerms};
use ployz_core::authority::validity::MAX_LIFETIME_MILLIS;
use ployz_core::authority::{
    CopyStep, CopyTerms, ServiceVersion, Signed, Signer, SignerKey, Timestamp,
};
use ployz_core::mirror::ListSnapshotsRequest;
use ployz_core::patch::Patch;
use ployz_core::{
    BirthNonce, BucketBackups, DockerVolumeName, Hint, MachineId, MachineTarget, Namespace,
    OperationId, PartialResult, ProvisionedVolumeMaximumBytes, RpcError, RpcErrorCode,
    SnapshotGuid, VolumeBirth, VolumeInventory, VolumeName, VolumeOrigin, op,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::authoring::{Authoring, acting_as_agent};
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
             the same command again to carry on.",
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
}

pub(in crate::handlers) fn run(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let volume = named(matches, "volume")?;
    let from = crate::handlers::required(matches, "from")?;
    let service = matches.get_one::<String>("service").cloned();
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        let namespace = authoring.namespace.clone();
        let source = namespace.volume_name(&switch::logical(&volume));
        let cluster = authoring.client.clone().confirm_entry().await?;
        let cluster =
            (cluster.and_then(ployz_core::Sealing::held_key)).ok_or(PatchDeployError::NoCluster)?;
        let kept = Kept::new(&authoring.config, &cluster, &source, &from);
        let begun = kept.read();
        let services = match &service {
            Some(typed) => vec![Switching::typed(&authoring, typed)?],
            None => on(&authoring, volume.as_str())?,
        };
        let Some(first) = services.first() else {
            let Some((done, into)) = switched_by(&authoring, begun.as_ref())? else {
                return Err(nobody_on(&authoring, &volume));
            };
            kept.forget();
            return Ok(out.done(
                &json!({ "volume": volume, "from": from, "into": into }),
                format!("Already switched {} to {into}.", names(&done)),
            )?);
        };
        let old = &first.on.volume.name;
        let listed = (authoring.client)
            .list_volumes(&authoring.live.machines)
            .await;
        let point = point(
            &mut authoring,
            &listed,
            (&volume, &source),
            (&from, &services),
        )
        .await?;
        let begun = begun.filter(|begun| begun.copy.machine == point.machine);
        let (into, birth) = new_volume(begun.as_ref(), (&namespace, &volume), &point, |name| {
            let docker = namespace.volume_name(name);
            (listed.successes.iter())
                .flat_map(|listing| &listing.value.volumes)
                .any(|volume| volume.id.name == docker)
        })?;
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
            birth,
            backup: point.backup,
            origin: point.origin,
            operation: OperationId::random(),
            issued_at,
            expires_at,
        };
        let (terms, _) = ployz_client::patch::fill_terms(&mut authoring.client, &patch, terms)
            .await
            .map_err(|error| switch::refused(root, error))?;
        let server = (authoring.live.machines.iter())
            .find(|machine| machine.machine.id == point.machine)
            .map_or_else(
                || point.machine.to_string(),
                |found| found.machine.name.to_string(),
            );
        for line in says(&names(&services), &volume, old, point.taken_at, &server) {
            ui::note(line);
        }
        person_only(ui::unasked(), acting_as_agent())
            .map_err(|error| error.hint(Rerun::again(root)))?;
        ui::confirm(
            &format!("Restore {volume}?"),
            |_| person_refusal(),
            "Nothing changed.",
        )?;
        let signer = switch::signer(&authoring)?;
        ui::note(format!("Copying {volume} into {into}."));
        let signing = (&signer, begun);
        let deployed =
            fill_and_switch(root, &mut authoring, (&patch, terms), signing, &kept).await?;
        let short = switch::unfinished(root, deployed.as_ref(), &services, &into);
        let undo = (services.iter())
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
            let copy_was_used = |deployed: &Deployed| !switch::back(deployed, &services).is_empty();
            if deployed.as_ref().is_some_and(copy_was_used) {
                kept.forget();
            }
            return Err(out.failed_after(answer, error));
        }
        kept.forget();
        let done = out.done(
            &answer,
            format!(
                "Switched {} to {into}. {old} is kept, but no longer backed up.",
                names(&services)
            ),
        )?;
        for undo in undo {
            ui::hint(&Hint::Undo(undo));
        }
        Ok(done)
    })
}

/// Each Service that mounts `volume`: they all move, since what one of them wrote to the old
/// copy the others would no longer see.
fn on(authoring: &Authoring, volume: &str) -> Result<Vec<Switching>, Error> {
    let base = authoring.base();
    let mut switching = Vec::new();
    for (id, service, specs) in base.services() {
        let Some(spec) = specs.first() else {
            continue;
        };
        let spec = spec.to_requested();
        let at = switch::mounted(&spec)
            .into_iter()
            .find(|mounted| mounted.volume.name.as_str() == volume)
            .and_then(|mounted| mounted.at.into_iter().next());
        if let Some(at) = at {
            switching.push(Switching::at((id, service), &spec, Some(&at))?);
        }
    }
    Ok(switching)
}

/// What an earlier run switched, and to which Volume, when it stopped before it could say so.
fn switched_by<'a>(
    authoring: &Authoring,
    begun: Option<&'a FillMount>,
) -> Result<Option<(Vec<Switching>, &'a str)>, Error> {
    let Some(begun) = begun else {
        return Ok(None);
    };
    let into = begun.copy.birth.name.as_str();
    let done = on(authoring, into)?;
    Ok((!done.is_empty()).then_some((done, into)))
}

fn nobody_on(authoring: &Authoring, volume: &VolumeName) -> Error {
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

/// Find the copy `from` names: a backup by its digest, else a snapshot on the Server that
/// writes the Volume.
async fn point(
    authoring: &mut Authoring,
    listed: &PartialResult<VolumeInventory, RpcError>,
    (volume, source): (&VolumeName, &DockerVolumeName),
    (from, services): (&str, &[Switching]),
) -> Result<Point, Error> {
    let source_held = switch::held(listed, source);
    if from.len() == 64 && from.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let backups = backup::listed(&mut authoring.client, "ployz volume restore").await?;
        let home = home(authoring, listed, services).ok_or_else(|| {
            Error::unavailable(format!(
                "The Server that runs {} isn't answering. Nothing changed.",
                names(services)
            ))
        })?;
        let source = match &source_held {
            Some(held) => origin(volume, services, held),
            None => None,
        };
        return backed_up(&backups, from, volume, home, source.as_ref());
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
        origin: origin(volume, services, &held),
        backup: None,
        size: held.size,
    })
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

/// Where the data in `volume` began, by the Service that runs on it or its Server's record.
fn origin(volume: &VolumeName, services: &[Switching], held: &Held) -> Option<VolumeOrigin> {
    let mounted = (services.iter())
        .map(|switching| &switching.on.volume)
        .find(|mounted| mounted.name.as_str() == volume.as_str())
        .map(|mounted| &mounted.birth);
    VolumeOrigin::of(mounted.or(held.birth.as_ref())?).ok()
}

/// The backup whose digest is `digest`, restored on `home`'s Server. One of another Volume is
/// refused when `volume`'s own data still says which it is.
fn backed_up(
    backups: &BucketBackups,
    digest: &str,
    volume: &VolumeName,
    home: MachineId,
    source: Option<&VolumeOrigin>,
) -> Result<Point, Error> {
    let (of, found) = (backups.volumes.iter())
        .flat_map(|of| of.backups.iter().map(move |backup| (of.volume, backup)))
        .find(|(_, backup)| backup.manifest.to_string() == digest.to_ascii_lowercase())
        .ok_or_else(|| {
            Error::not_found(format!("The bucket holds no backup {digest}."))
                .hint(Hint::Inspect("ployz backup list".into()))
        })?;
    if source.is_some_and(|source| *source != of) {
        return Err(Error::conflict(format!(
            "That backup is of another Volume, not {volume}. Nothing changed."
        ))
        .hint(Hint::Inspect("ployz backup list".into())));
    }
    Ok(Point {
        machine: home,
        guid: found.guid,
        taken_at: at(found.snapped)?,
        origin: Some(of),
        backup: Some(BackupSource {
            manifest: found.manifest,
            record: backups.record,
        }),
        size: ProvisionedVolumeMaximumBytes::try_from(found.bound).map_err(Error::command)?,
    })
}

fn at(seconds: u64) -> Result<Timestamp, Error> {
    Timestamp::from_millis(seconds.saturating_mul(1000)).map_err(Error::command)
}

/// The Volume the copy goes into: the one an earlier run began, so its data isn't copied
/// twice, else a new one.
fn new_volume(
    begun: Option<&FillMount>,
    (namespace, volume): (&Namespace, &VolumeName),
    point: &Point,
    held: impl Fn(&DockerVolumeName) -> bool,
) -> Result<(DockerVolumeName, VolumeBirth), Error> {
    if let Some(begun) = begun {
        let birth = begun.copy.birth.clone();
        return Ok((DockerVolumeName::parse(&birth.name)?, birth));
    }
    let name = unused(volume, point.taken_at, held)?;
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

/// The new Volume's name: the old one and when the copy was taken, and a number after it when
/// a Server holds one of that name.
fn unused(
    volume: &VolumeName,
    taken_at: Timestamp,
    held: impl Fn(&DockerVolumeName) -> bool,
) -> Result<DockerVolumeName, Error> {
    let stamp: String = (taken_at.utc().chars())
        .filter(char::is_ascii_digit)
        .collect();
    let (day, time) = stamp.split_at(8);
    let first = format!("{volume}-{day}-{time}");
    let mut name = VolumeName::parse(&first)?;
    let mut next = 2;
    while held(&switch::logical(&name)) {
        name = VolumeName::parse(format!("{first}-{next}"))?;
        next += 1;
    }
    Ok(switch::logical(&name))
}

/// What a person confirms: what runs on which copy, where, and what isn't in it.
fn says(
    services: &str,
    volume: &VolumeName,
    old: &DockerVolumeName,
    taken_at: Timestamp,
    server: &str,
) -> [String; 3] {
    let taken = taken_at.day_and_time(Timestamp::now());
    [
        format!("{services} will run on a copy of {volume} from {taken}, on {server}."),
        format!("Once the copy is made, the switch stops {services} briefly."),
        format!("Anything written since {taken} stays in {old}."),
    ]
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

/// Fill the new Volume and switch, under what an earlier run signed when that still holds, else
/// under a new signature of the same copy, kept before a Server sees it. A Server that refused
/// a copy refuses it for good, so that one is forgotten and the next run makes another.
async fn fill_and_switch(
    root: &ArgMatches,
    authoring: &mut Authoring,
    (patch, mut terms): (&Patch, FillMountTerms),
    (signer, mut begun): (&Signer, Option<FillMount>),
    kept: &Kept,
) -> Result<Option<Deployed>, Error> {
    let cancellation = cancellation_on_ctrl_c();
    loop {
        let again = begun.is_some();
        let signed = match begun.take() {
            Some(begun) => begun,
            None if terms.specs.is_empty() => return Ok(None),
            None => {
                (terms.copy.issued_at, terms.copy.expires_at) = window();
                let signed = sign(&terms, signer)?;
                kept.write(&signed)?;
                signed
            }
        };
        let (progress, events) = tokio::sync::mpsc::unbounded_channel();
        let deploying = ployz_client::patch::fill_and_deploy(
            &mut authoring.client,
            patch,
            &signed,
            &cancellation,
            Some(progress),
        );
        let (deployed, ()) = tokio::join!(deploying, switch::telling(events));
        let error = match deployed {
            Ok(deployed) => return Ok(deployed),
            Err(error) => error,
        };
        if cancellation.is_cancelled() {
            return Err(Error::unavailable(
                "Stopped before the switch. Run it again to carry on with the same copy.",
            )
            .hint(Rerun::again(root)));
        }
        let changed = matches!(error, PatchDeployError::Changed { .. });
        let refused = matches!(&error, PatchDeployError::Fill { source, .. }
            if source.code != RpcErrorCode::Unavailable);
        if again && (changed || refused) {
            continue;
        }
        if refused {
            kept.forget();
        }
        let error = switch::refused(root, error);
        return Err(match changed {
            true => error.hint(Rerun::again(root)),
            false => error,
        });
    }
}

fn sign(terms: &FillMountTerms, signer: &Signer) -> Result<FillMount, Error> {
    let draft = (terms.draft(SignerKey::from(signer.public()))).map_err(Error::command)?;
    let bundle = Signed::sign(&draft.bundle, signer).map_err(Error::command)?;
    draft.signed(&bundle).map_err(Error::command)
}

/// What a restore signed, on this computer until its switch is done. It holds no secret: a
/// Server takes the copy once, and each version names the whole spec it starts.
struct Kept(PathBuf);

#[derive(Serialize, Deserialize)]
struct Begun {
    copy: CopyStep,
    step: Signed<CopyStep>,
    versions: Vec<Signed<ServiceVersion>>,
}

impl Kept {
    fn new(
        config: &Path,
        cluster: &ployz_core::SealingPublicKey,
        source: &DockerVolumeName,
        from: &str,
    ) -> Self {
        let name = hex::encode(format!("{source}@{from}"));
        Self(
            (ConfigDir::new(config).pending_steps())
                .join(hex::encode(cluster.as_bytes()))
                .join(format!("{name}.json")),
        )
    }

    /// What an earlier run of the same command signed. An unreadable one is none: a new
    /// signature then makes a new copy.
    fn read(&self) -> Option<FillMount> {
        let begun: Begun = serde_json::from_slice(&std::fs::read(&self.0).ok()?).ok()?;
        Some(FillMount {
            copy: begun.copy,
            step: begun.step,
            versions: begun.versions,
        })
    }

    fn write(&self, signed: &FillMount) -> Result<(), Error> {
        let begun = Begun {
            copy: signed.copy.clone(),
            step: signed.step.clone(),
            versions: signed.versions.clone(),
        };
        let contents = serde_json::to_vec(&begun).map_err(Error::command)?;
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
