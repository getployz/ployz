use std::collections::BTreeSet;

use clap::{ArgMatches, Command};
use ployz_core::{
    CopyMove, DeployWarning, DockerVolumeName, MachineId, MachineObservation, Namespace,
    RpcErrorCode, ServiceName, VolumeCopy,
    authority::{ConfirmationStep, ConfirmationTerms, RetireStep, Signed, SignerKey, Timestamp},
};
use ployz_store::{EnvironmentRef, VolumeName, VolumeQuery};
use serde_json::json;

use super::restore::{copies, docker_volume};
use super::snapshot::{context, device_signer, pending_restore};
use crate::cli::{Rerun, positional, value};
use crate::failover::FailoverChoice;
use crate::handlers::{Error, leaf_matches, store};

pub(in crate::handlers) fn failover_command(command: Command) -> Command {
    store::scoped(
        command.about("Start a Volume's service from its Mirror when its Server stops answering"),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SERVER")
            .help("The Server whose Mirror takes over [default: the one with the newest point]"),
    )
    .arg(crate::cli::yes("Fail over without asking"))
}

pub(in crate::handlers) fn start_anyway_command(command: Command) -> Command {
    store::scoped(command.about(
        "Start a Volume's service again on the Server that handed it to one that stopped answering",
    ))
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("on", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server that handed it on"),
    )
    .arg(crate::cli::yes("Start without asking"))
}

pub(in crate::handlers) fn retire_command(command: Command) -> Command {
    store::scoped(command.about(
        "Stop an old copy of a Volume's service for good, or drop a failover that never started",
    ))
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("on", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server the old copy or the failover is on"),
    )
    .arg(crate::cli::yes("Retire without asking"))
}

struct Located {
    volume: VolumeName,
    namespace: Namespace,
    docker: DockerVolumeName,
    service: ServiceName,
    environment: EnvironmentRef,
    listed: ployz_store::VolumesView,
}

struct Found {
    volume: VolumeName,
    namespace: Namespace,
    docker: DockerVolumeName,
    environment: EnvironmentRef,
    listed: ployz_store::VolumesView,
}

impl Found {
    fn serving(self, saved: Option<&ServiceName>) -> Result<Located, Error> {
        let service = service_of(&self.volume, &self.listed.volumes, saved)?;
        Ok(Located {
            volume: self.volume,
            namespace: self.namespace,
            docker: self.docker,
            service,
            environment: self.environment,
            listed: self.listed,
        })
    }
}

fn service_of(
    volume: &VolumeName,
    listed: &[ployz_store::VolumeListing],
    saved: Option<&ServiceName>,
) -> Result<ServiceName, Error> {
    match (
        only_service(volume, crate::failover::mounting(volume, listed)),
        saved,
    ) {
        (Err(_), Some(saved)) => Ok(saved.clone()),
        (mounted, _) => mounted,
    }
}

fn located(root: &ArgMatches) -> Result<Located, Error> {
    found(root)?.serving(None)
}

fn found(root: &ArgMatches) -> Result<Found, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let view = store.read(&VolumeQuery {
        environment: environment.clone(),
        volume: volume.clone(),
    })?;
    let (namespace, docker) =
        docker_volume(&store, &volume, &view.volume.volume.id, &view.environment)?;
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: environment.clone(),
    })?;
    Ok(Found {
        volume,
        namespace,
        docker,
        environment,
        listed,
    })
}

fn located_back(root: &ArgMatches) -> Result<Located, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let view = store.read(&ployz_store::VolumesQuery {
        environment: environment.clone(),
    })?;
    let named = view
        .volumes
        .iter()
        .find(|listing| listing.volume.name == volume)
        .ok_or_else(|| Error::not_found(format!("No volume {volume} is in this environment.")))?;
    let moved_from = named
        .restore
        .as_ref()
        .filter(|restore| restore.moved)
        .and_then(|restore| restore.from.clone());
    let (old, service) = match moved_from {
        Some(from) => (
            from,
            only_service(&volume, named.mounts.iter().map(|mount| &mount.service))?,
        ),
        None => {
            let moves = view.volumes.iter().filter(|listing| {
                listing
                    .restore
                    .as_ref()
                    .is_some_and(|restore| restore.moved && restore.from.as_ref() == Some(&volume))
            });
            let mounts = named
                .mounts
                .iter()
                .chain(moves.flat_map(|listing| &listing.mounts));
            (
                volume.clone(),
                only_service(&volume, mounts.map(|mount| &mount.service))?,
            )
        }
    };
    let listing = view
        .volumes
        .iter()
        .find(|listing| listing.volume.name == old)
        .ok_or_else(|| Error::not_found(format!("No volume {old} is in this environment.")))?;
    let (namespace, docker) = docker_volume(&store, &old, &listing.volume.id, &view.environment)?;
    Ok(Located {
        volume: old,
        namespace,
        docker,
        service,
        environment,
        listed: view,
    })
}

fn only_service<'a>(
    volume: &VolumeName,
    mounts: impl Iterator<Item = &'a ServiceName>,
) -> Result<ServiceName, Error> {
    let services: BTreeSet<&ServiceName> = mounts.collect();
    let mut each = services.into_iter();
    match (each.next(), each.next()) {
        (Some(service), None) => Ok(service.clone()),
        (None, _) => Err(Error::coded(
            RpcErrorCode::Conflict,
            format!("No service mounts {volume}, so nothing starts from it."),
        )),
        (Some(_), Some(_)) => Err(Error::coded(
            RpcErrorCode::Conflict,
            format!("More than one service mounts {volume}, so it can't start somewhere else."),
        )),
    }
}

fn named(machines: &[MachineObservation], target: &str) -> Result<MachineId, Error> {
    let id = MachineId::parse(target).ok();
    machines
        .iter()
        .find(|observed| Some(observed.machine.id) == id)
        .or_else(|| {
            machines
                .iter()
                .find(|observed| observed.machine.name.as_str() == target)
        })
        .map(|observed| observed.machine.id)
        .ok_or_else(|| Error::not_found(format!("No Server {target} is in this Cluster.")))
}

fn name_of(machines: &[MachineObservation], id: MachineId) -> String {
    machines
        .iter()
        .find(|observed| observed.machine.id == id)
        .map_or_else(
            || id.to_string(),
            |observed| observed.machine.name.to_string(),
        )
}

fn pick(
    choices: Vec<FailoverChoice>,
    to: Option<&str>,
    volume: &VolumeName,
) -> Result<FailoverChoice, Error> {
    let Some(to) = to else {
        return choices.into_iter().find(|choice| choice.blocked.is_none()).ok_or_else(|| {
            Error::not_found(format!(
                "No Server holds a Mirror of {volume} that can take over. A Mirror must answer and hold a whole point."
            ))
        });
    };
    let id = MachineId::parse(to).ok();
    let choice = choices
        .into_iter()
        .find(|choice| Some(choice.server) == id || choice.server_name == to)
        .ok_or_else(|| {
            Error::not_found(format!(
                "{to} holds no Mirror of {volume} that can take over. Leave out --to to use the newest one."
            ))
        })?;
    if let Some(blocked) = &choice.blocked {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!("{to} can't take over {volume}: {blocked}. Nothing changed."),
        ));
    }
    Ok(choice)
}

fn when(taken_at: Timestamp) -> String {
    let now = chrono::Utc::now();
    i64::try_from(taken_at.as_millis())
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map_or_else(String::new, |at| {
            format!(
                "{} ({})",
                at.format("%b %-d %H:%M UTC"),
                crate::ui::ago(at, now)
            )
        })
}

fn asked(root: &ArgMatches, question: &str, what: &str) -> Result<(), Error> {
    if leaf_matches(root).get_flag("yes") {
        return Ok(());
    }
    crate::ui::confirm(
        question,
        |why| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!("{what} needs your yes, and {why}. Nothing changed."),
            )
            .hint(Rerun::again(root).switch("yes"))
        },
        "Nothing changed.",
    )
}

fn in_flight_moves(
    store: &store::Store<'_>,
    environment: &EnvironmentRef,
) -> Result<Vec<CopyMove>, Error> {
    let page = store.read(&ployz_store::DeploymentsQuery {
        environment: environment.clone(),
        limit: Some(1),
        cursor: None,
        service: None,
    })?;
    let mut moves = Vec::new();
    for running in page.in_flight {
        let view = store.read(&ployz_store::DeploymentQuery { id: running.id })?;
        moves.extend(view.preview.into_iter().flat_map(|preview| preview.moves));
    }
    Ok(moves)
}

fn signed_confirmation(
    signer: &ployz_core::authority::Signer,
    terms: &ConfirmationTerms,
) -> Result<Signed<ConfirmationStep>, Error> {
    let (body, bundle) =
        ConfirmationStep::drafted(terms, SignerKey::Device(signer.public().into()))
            .map_err(Error::command)?;
    Signed::proposed(
        &body,
        Signed::sign(&bundle, signer).map_err(Error::command)?,
    )
    .map_err(Error::command)
}

pub(in crate::handlers) fn failover(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let found = found(root)?;
    let store = store::store(root)?;
    let runtime = crate::handlers::runtime()?;
    let to = matches.get_one::<String>("to").map(String::as_str);
    let (mut client, machines, pending) = runtime.block_on(async {
        let mut client = crate::handlers::route::connect(matches, context(matches)).await?;
        let machines = client.machines().await?;
        let cluster = crate::failover::cluster_of(&client, &machines).await?;
        let pending = Pending::of(
            root,
            &cluster,
            "failover",
            (&found.docker, &format!("failover of {}", found.volume)),
        )?;
        Ok::<_, Error>((client, machines, pending))
    })?;
    let saved = pending.step();
    let saved_service = saved
        .as_ref()
        .and_then(|step| step.open().ok())
        .map(|body| body.service);
    let at = found.serving(saved_service.as_ref())?;
    crate::failover::one_governed_volume(&at.listed.volumes, &at.service)?;
    if let Some(step) = saved {
        let body = step.open().map_err(Error::command)?;
        let named = to.map(|to| named(&machines, to)).transpose()?;
        if !resumes(&body, &at.service, named) {
            return Err(pending.conflict(
                &format!(
                    "An earlier failover of {} to {} may already have landed.",
                    at.volume,
                    name_of(&machines, body.target)
                ),
                &format!("ployz volume failover {}", at.volume),
            ));
        }
        let Some(landed) = body.volumes.first() else {
            pending.done(&step)?;
            return Err(Error::usage(
                "the failover this computer sent names no volume; fail over again",
            ));
        };
        let (into, taken_at) = (landed.name.clone(), landed.taken_at);
        let started = pending.finish(&runtime, &client, step, |step| {
            record_failover(&store, &at.environment, step)
        })?;
        let listed = store.read(&ployz_store::VolumesQuery {
            environment: at.environment.clone(),
        })?;
        crate::handlers::key::repoint(matches, &replaced(&at, &listed.volumes, &body.volumes));
        let restored = crate::failover::restored_as(&listed.volumes, &into)
            .map_or_else(|| into.to_string(), ToString::to_string);
        return failed_over(
            out,
            &at,
            (
                &name_of(&machines, body.target),
                &name_of(&machines, body.skipped.machine),
            ),
            taken_at,
            &restored,
            started.number,
        );
    }
    let choice = runtime.block_on(async {
        let rows = client.runtime_rows().await?;
        if let Some(writer) = copies(&client, &rows, &at.docker, false)
            .await
            .into_iter()
            .find(|seen| {
                matches!(
                    seen.copy,
                    Ok(Some(VolumeCopy::Root {
                        readonly: false,
                        ..
                    }))
                )
            })
        {
            return Err(Error::coded(
                RpcErrorCode::Conflict,
                format!(
                    "{} writes {} and answers, so there's nothing to fail over.",
                    writer.name, at.volume
                ),
            ));
        }
        let choices = crate::failover::choices(&mut client, &at.docker).await?;
        pick(choices, to, &at.volume)
    })?;
    let moves = in_flight_moves(&store, &at.environment)?;
    let skipped = name_of(&machines, choice.skipped.machine);
    let also = crate::failover::handing_to(&choice, &at.service, &moves)
        .map_or_else(String::new, |holder| {
            format!(" or {}", name_of(&machines, holder.machine))
        });
    let (service, volume, to, point) = (
        &at.service,
        &at.volume,
        &choice.server_name,
        when(choice.taken_at),
    );
    asked(
        root,
        &format!(
            "{service} may still be running on {skipped}{also}, and writes to {volume} after {point} may be lost. Start {service} on {to} from its Mirror?"
        ),
        &format!("Failing {volume} over"),
    )?;
    let signer = device_signer(root)?;
    let seconds = choice.taken_at.as_millis() / 1000;
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: at.environment.clone(),
    })?;
    if let Some(earlier) =
        crate::failover::staged_elsewhere(&listed.volumes, &at.volume, &at.service, seconds)
    {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "{service} already mounts {earlier}, from a failover of {volume} staged at another point that may already have landed. Run ployz volume failover {volume} on the computer that started it to finish it. Nothing was signed."
            ),
        ));
    }
    let (into, birth, restored, staged) =
        match pending_restore(&store, &at.environment, &at.volume, seconds)? {
            Some(pending) => (pending.into, pending.birth, pending.name, false),
            None => {
                let staged = store.write(&ployz_store::RestoreVolume {
                    id: ployz_store::VolumeId::parse(store::mint())?,
                    environment: at.environment.clone(),
                    volume: at.volume.clone(),
                    at: seconds,
                    name: None,
                    keep_as_new: false,
                })?;
                (staged.into, staged.birth, staged.volume.name, true)
            }
        };
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: at.environment.clone(),
    })?;
    if !mounts(&listed.volumes, &restored, &at.service) {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "{} doesn't mount {restored}, so failing over into it wouldn't start it. Nothing was signed.",
                at.service
            ),
        ));
    }
    let terms = runtime.block_on(crate::failover::failover_terms(
        &client,
        &choice,
        at.service.clone(),
        (&into, &birth),
        &moves,
    ))?;
    let step = signed_confirmation(&signer, &terms)?;
    let started = pending
        .finish(&runtime, &client, step, |step| {
            record_failover(&store, &at.environment, step)
        })
        .map_err(|unsent| match unsent {
            Unsent::Refused(refused) if staged => {
                let report = refused.report();
                Error::coded(
                    report.code,
                    format!(
                        "{} {restored} stays staged for it; discard it with {}.",
                        report.message,
                        discard_restore(matches, &at.service, (&at.volume, &restored)),
                    ),
                )
            }
            Unsent::Refused(error) | Unsent::Failed(error) => error,
        })?;
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: at.environment.clone(),
    })?;
    crate::handlers::key::repoint(matches, &replaced(&at, &listed.volumes, &terms.volumes));
    failed_over(
        out,
        &at,
        (to, &skipped),
        choice.taken_at,
        &restored.to_string(),
        started.number,
    )
}

fn in_the_way(
    matches: &ArgMatches,
    listed: &[ployz_store::VolumeListing],
    named: &VolumeName,
) -> Result<(), Error> {
    for (from, restored) in failover_leftovers(listed, named) {
        let mounted = listed
            .iter()
            .filter(|listing| listing.volume.name == restored)
            .flat_map(|listing| &listing.mounts)
            .next();
        if let Some(mount) = mounted {
            return Err(Error::coded(
                RpcErrorCode::Conflict,
                format!(
                    "{restored} is staged in place of {from}, so Start anyway can't start {}. Finish its failover with {}, or discard it with {}, then start anyway again. Nothing was sent.",
                    mount.service,
                    store::next(matches, &["volume", "failover", from.as_str()]),
                    discard_restore(matches, &mount.service, (&from, &restored)),
                ),
            ));
        }
    }
    Ok(())
}

fn discard_restore(
    matches: &ArgMatches,
    service: &ServiceName,
    (from, restored): (&VolumeName, &VolumeName),
) -> String {
    format!(
        "{} and {}",
        store::next(matches, &["discard", &format!("volumes.{restored}")]),
        store::next(matches, &["discard", &format!("{service}.mounts.{from}")]),
    )
}

fn failover_leftovers(
    listed: &[ployz_store::VolumeListing],
    named: &VolumeName,
) -> Vec<(VolumeName, VolumeName)> {
    let restore = |listing: &ployz_store::VolumeListing| listing.restore.clone();
    let from_named = |listing: &ployz_store::VolumeListing| {
        listing.volume.name == *named
            || restore(listing)
                .is_some_and(|restore| restore.moved && restore.from.as_ref() == Some(named))
    };
    let sources: BTreeSet<&VolumeName> = listed
        .iter()
        .filter(|listing| from_named(listing))
        .map(|listing| &listing.volume.name)
        .collect();
    listed
        .iter()
        .filter_map(|listing| {
            let restore = restore(listing)?;
            let from = restore.from?;
            (restore.state == ployz_store::RestoreState::Pending
                && !restore.moved
                && sources.contains(&from))
            .then(|| (from, listing.volume.name.clone()))
        })
        .collect()
}

fn record_failover(
    store: &store::Store<'_>,
    environment: &EnvironmentRef,
    step: Signed<ConfirmationStep>,
) -> Result<(), Error> {
    store.write(&ployz_store::RecordFailover {
        environment: environment.clone(),
        step,
    })?;
    Ok(())
}

fn failed_over(
    out: crate::ui::Answer,
    at: &Located,
    (to, skipped): (&str, &str),
    taken_at: Timestamp,
    restored: &str,
    number: u64,
) -> Result<crate::ui::Done, Error> {
    let (service, volume, point) = (&at.service, &at.volume, when(taken_at));
    out.reply(
        &json!({
            "volume": volume,
            "service": service,
            "server": to,
            "past": skipped,
            "taken_at": taken_at,
            "restored": restored,
            "number": number,
        }),
        || {
            crate::ui::stream(format!(
                "{service} takes over on {to} from {volume}'s Mirror as of {point}, in new volume {restored}."
            ));
            crate::ui::note(format!(
                "Deploy to start it there. If {skipped} comes back, retire its old copy with ployz volume retire {restored} --on {skipped}."
            ));
        },
    ).map_err(Into::into)
}

pub(in crate::handlers) fn start_anyway(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: store::environment(matches)?,
    })?;
    in_the_way(
        matches,
        &listed.volumes,
        &store::volume_name(matches, "volume")?,
    )?;
    let at = located_back(root)?;
    crate::failover::one_governed_volume(&at.listed.volumes, &at.service)?;
    let on = matches
        .get_one::<String>("on")
        .cloned()
        .ok_or_else(|| Error::usage("name the Server with --on"))?;
    let runtime = crate::handlers::runtime()?;
    let (client, machines, server, pending) = runtime.block_on(async {
        let mut client = crate::handlers::route::connect(matches, context(matches)).await?;
        let machines = client.machines().await?;
        let server = named(&machines, &on)?;
        let cluster = crate::failover::cluster_of(&client, &machines).await?;
        let pending = Pending::of(
            root,
            &cluster,
            "start-anyway",
            (&at.docker, &format!("Start anyway of {}", at.volume)),
        )?;
        Ok::<_, Error>((client, machines, server, pending))
    })?;
    if let Some(step) = pending.step() {
        let body = step.open().map_err(Error::command)?;
        if !resumes(&body, &at.service, Some(server)) {
            let earlier = name_of(&machines, body.target);
            return Err(pending.conflict(
                &format!(
                    "An earlier Start anyway of {} on {earlier} may already have landed.",
                    at.volume
                ),
                &format!("ployz volume start-anyway {} --on {earlier}", at.volume),
            ));
        }
        let point = body
            .volumes
            .first()
            .map(|confirmed| when(confirmed.taken_at))
            .unwrap_or_default();
        let mut remounted = Vec::new();
        let started = pending.finish(&runtime, &client, step, |step| {
            remounted = record_start_anyway(&store, &at.environment, step)?;
            Ok(())
        })?;
        let listed = store
            .read(&ployz_store::VolumesQuery {
                environment: at.environment.clone(),
            })
            .map(|listed| listed.volumes)
            .unwrap_or_default();
        crate::handlers::key::repoint(
            matches,
            &self::remounted(&at, (remounted, &listed), &body.volumes),
        );
        return started_anyway(
            out,
            &at,
            (
                &name_of(&machines, body.target),
                &name_of(&machines, body.skipped.machine),
            ),
            &point,
            started.number,
        );
    }
    let terms = runtime.block_on(crate::failover::start_anyway_terms(
        &client,
        server,
        std::slice::from_ref(&at.docker),
    ))?;
    if terms.service != at.service {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "{on} handed on {}, not {}, so it can't start {} again.",
                terms.service, at.service, at.volume
            ),
        ));
    }
    let silent = name_of(&machines, terms.skipped.machine);
    let (service, volume) = (&at.service, &at.volume);
    let point = terms
        .volumes
        .first()
        .map(|confirmed| when(confirmed.taken_at))
        .unwrap_or_default();
    let question = if terms.before.iter().any(|holder| holder.machine == server) {
        format!(
            "{service}'s failover to {silent} never started. Start it again on {on} from {volume}? Nothing is lost."
        )
    } else {
        format!(
            "{service} was handed to {silent}. Start it again on {on} from {volume} as of {point}? Anything {silent} wrote after that may be lost, and {on} refuses while {silent} answers."
        )
    };
    asked(root, &question, &format!("Starting {service} anyway"))?;
    let signer = device_signer(root)?;
    let step = signed_confirmation(&signer, &terms)?;
    let mut remounted = Vec::new();
    let started = pending.finish(&runtime, &client, step, |step| {
        remounted = record_start_anyway(&store, &at.environment, step)?;
        Ok(())
    })?;
    let listed = store
        .read(&ployz_store::VolumesQuery {
            environment: at.environment.clone(),
        })
        .map(|listed| listed.volumes)
        .unwrap_or_default();
    crate::handlers::key::repoint(
        matches,
        &self::remounted(&at, (remounted, &listed), &terms.volumes),
    );
    started_anyway(out, &at, (&on, &silent), &point, started.number)
}

fn replaced(
    at: &Located,
    listed: &[ployz_store::VolumeListing],
    volumes: &[ployz_core::authority::ConfirmedVolume],
) -> Vec<crate::handlers::key::Replaced> {
    volumes
        .iter()
        .filter_map(|confirmed| {
            let mirror = confirmed.mirror.as_ref()?;
            let (listing, restore) = listed.iter().find_map(|listing| {
                let restore = listing.restore.as_ref()?;
                (restore.into.as_ref() == Some(&confirmed.name)
                    && restore.source.as_ref() == Some(&mirror.of))
                .then_some((listing, restore))
            })?;
            let origin =
                ployz_core::VolumeOrigin::expected(restore.source_birth.as_ref(), &mirror.of)
                    .ok()?;
            Some(crate::handlers::key::Replaced {
                service: at.service.clone(),
                from: crate::handlers::key::lineage(
                    listed,
                    &at.service,
                    ployz_core::authority::GrantVolume {
                        origin,
                        name: mirror.of.clone(),
                    },
                ),
                to: ployz_core::authority::GrantVolume {
                    origin: confirmed.origin,
                    name: confirmed.name.clone(),
                },
                from_name: restore
                    .from
                    .as_ref()
                    .map_or_else(|| mirror.of.to_string(), ToString::to_string),
                to_name: listing.volume.name.to_string(),
            })
        })
        .collect()
}

fn record_start_anyway(
    store: &store::Store<'_>,
    environment: &EnvironmentRef,
    step: Signed<ConfirmationStep>,
) -> Result<Vec<ployz_store::Remounted>, Error> {
    let recorded = store.write(&ployz_store::RecordStartAnyway {
        environment: environment.clone(),
        step,
    })?;
    Ok(recorded.remounted)
}

fn remounted(
    at: &Located,
    (remounted, listed): (Vec<ployz_store::Remounted>, &[ployz_store::VolumeListing]),
    signed: &[ployz_core::authority::ConfirmedVolume],
) -> Vec<crate::handlers::key::Replaced> {
    remounted
        .into_iter()
        .filter(|remounted| {
            signed.iter().any(|confirmed| {
                confirmed.name == remounted.to.name && confirmed.origin == remounted.to.origin
            })
        })
        .map(|remounted| crate::handlers::key::Replaced {
            service: at.service.clone(),
            from: crate::handlers::key::lineage(listed, &at.service, remounted.from),
            to: remounted.to,
            from_name: remounted.from_name.to_string(),
            to_name: remounted.to_name.to_string(),
        })
        .collect()
}

fn started_anyway(
    out: crate::ui::Answer,
    at: &Located,
    (on, silent): (&str, &str),
    point: &str,
    number: u64,
) -> Result<crate::ui::Done, Error> {
    let (service, volume) = (&at.service, &at.volume);
    out.reply(
        &json!({
            "volume": volume,
            "service": service,
            "server": on,
            "past": silent,
            "number": number,
        }),
        || {
            crate::ui::stream(format!(
                "{service} can start again on {on} from {volume} as of {point}, mounted where its move was."
            ));
            crate::ui::note(format!(
                "Deploy to start it there. If {silent} comes back, retire its copy with ployz volume retire {volume} --on {silent}."
            ));
        },
    ).map_err(Into::into)
}

struct Pending {
    path: std::path::PathBuf,
    _held: std::fs::File,
}

impl Pending {
    fn of(
        root: &ArgMatches,
        cluster: &ployz_core::SealingPublicKey,
        kind: &str,
        (volume, what): (&DockerVolumeName, &str),
    ) -> Result<Self, Error> {
        let config = crate::handlers::config_path(root)?;
        Self::at(
            &crate::config_dir::ConfigDir::new(&config).pending_steps(),
            cluster,
            kind,
            (volume, what),
        )
    }

    fn at(
        dir: &std::path::Path,
        cluster: &ployz_core::SealingPublicKey,
        kind: &str,
        (volume, what): (&DockerVolumeName, &str),
    ) -> Result<Self, Error> {
        let dir = dir.join(hex::encode(cluster.as_bytes()));
        std::fs::create_dir_all(&dir).map_err(Error::command)?;
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(format!("{kind}-{volume}.lock")))
            .map_err(Error::command)?;
        match rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => {
                return Err(Error::coded(
                    RpcErrorCode::Conflict,
                    format!("Another {what} is running. Nothing was sent."),
                ));
            }
            Err(error) => return Err(Error::command(std::io::Error::from(error))),
        }
        Ok(Self {
            path: dir.join(format!("{kind}-{volume}.json")),
            _held: held,
        })
    }

    fn conflict(&self, earlier: &str, finish: &str) -> Error {
        Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "{earlier} Run {finish} to finish it, or delete {} to drop it. Nothing was sent.",
                self.path.display()
            ),
        )
    }

    fn step(&self) -> Option<Signed<ConfirmationStep>> {
        let bytes = std::fs::read(&self.path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn keep(&self, step: &Signed<ConfirmationStep>) -> Result<(), Error> {
        let bytes = serde_json::to_vec(step).map_err(Error::command)?;
        crate::atomic_file::replace(&self.path, &bytes, crate::atomic_file::OWNER_ONLY)
            .map_err(|error| Error::command(std::io::Error::from(error)))
    }

    fn done(&self, sent: &Signed<ConfirmationStep>) -> Result<(), Error> {
        if self.step().as_ref() != Some(sent) {
            return Ok(());
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::command(error)),
        }
    }

    fn finish(
        &self,
        runtime: &tokio::runtime::Runtime,
        client: &crate::connect::Client,
        step: Signed<ConfirmationStep>,
        record: impl FnOnce(Signed<ConfirmationStep>) -> Result<(), Error>,
    ) -> Result<crate::failover::ConfirmedStart, Unsent> {
        self.keep(&step)?;
        let started = match runtime.block_on(crate::failover::confirm(client, step.clone())) {
            Ok(started) => started,
            Err(error) if may_have_landed(&error) => return Err(Unsent::Failed(error.into())),
            Err(error) => {
                self.done(&step)?;
                return Err(Unsent::Refused(error.into()));
            }
        };
        record(step.clone())?;
        self.done(&step)?;
        Ok(started)
    }
}

enum Unsent {
    Refused(Error),
    Failed(Error),
}

impl From<Error> for Unsent {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<Unsent> for Error {
    fn from(unsent: Unsent) -> Self {
        match unsent {
            Unsent::Refused(error) | Unsent::Failed(error) => error,
        }
    }
}

fn mounts(
    listed: &[ployz_store::VolumeListing],
    volume: &VolumeName,
    service: &ServiceName,
) -> bool {
    listed.iter().any(|listing| {
        listing.volume.name == *volume
            && listing.mounts.iter().any(|mount| mount.service == *service)
    })
}

fn resumes(body: &ConfirmationStep, service: &ServiceName, target: Option<MachineId>) -> bool {
    body.service == *service && target.is_none_or(|target| target == body.target)
}

fn may_have_landed(error: &ployz_core::RpcError) -> bool {
    error.code.retry() == ployz_core::Retry::Now || error.code == RpcErrorCode::Internal
}

#[derive(Debug, PartialEq)]
struct OldCopy {
    birth: ployz_core::baton::ServiceBirth,
    number: u64,
    branch: Option<ployz_core::authority::StepDigest>,
    unanswered: bool,
    old_writer: Option<ployz_core::OldWriter>,
}

fn failover_beside(
    warnings: &[DeployWarning],
    server: MachineId,
    service: &ServiceName,
) -> Option<String> {
    crate::failover::unstarted_failovers(warnings, server)
        .find(|failover| failover.service == service)
        .map(|failover| crate::failover::keep_old_writer(&failover))
}

fn old_copy(
    warnings: Vec<DeployWarning>,
    server: MachineId,
    service: &ServiceName,
) -> Option<OldCopy> {
    warnings.into_iter().find_map(|warning| {
        let DeployWarning::OldCopy {
            service: named,
            machine_id,
            birth,
            number,
            branch,
            unanswered,
            old_writer,
            ..
        } = warning
        else {
            return None;
        };
        (machine_id == server && named == *service).then_some(OldCopy {
            birth,
            number,
            branch,
            unanswered,
            old_writer,
        })
    })
}

pub(in crate::handlers) fn retire(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let at = located(root)?;
    let on = matches
        .get_one::<String>("on")
        .cloned()
        .ok_or_else(|| Error::usage("name the Server with --on"))?;
    let (service, volume) = (&at.service, &at.volume);
    let runtime = crate::handlers::runtime()?;
    let found = runtime.block_on(async {
        let mut client = crate::handlers::route::connect(matches, context(matches)).await?;
        let machines = client.machines().await?;
        let server = named(&machines, &on)?;
        let line = crate::failover::failover_line_on(&client, server, service, &at.namespace).await;
        let staged = line
            .as_ref()
            .and_then(|line| staged_failover(&at.listed.volumes, volume, &line.origins));
        let warnings = crate::failover::old_copies_on(&client, &machines, &at.namespace).await;
        if let Some(refusal) = failover_beside(&warnings, server, service) {
            return Err(Error::coded(RpcErrorCode::Conflict, refusal));
        }
        let Some(OldCopy {
            birth,
            number,
            branch,
            unanswered,
            old_writer,
        }) = old_copy(warnings, server, service)
        else {
            if let (Some(from), Some(true)) = (staged, line.map(|line| line.dropped)) {
                return Ok(Err(from));
            }
            return Err(Error::not_found(format!(
                "{on} has no old {service} a failover went past, so there's nothing to retire."
            )));
        };
        if unanswered {
            return Err(Error::coded(
                RpcErrorCode::Unavailable,
                format!("{on} isn't answering. Retire its old {service} once it answers."),
            ));
        }
        Ok::<_, Error>(Ok((
            client, server, birth, number, branch, old_writer, staged,
        )))
    })?;
    let (client, server, birth, number, branch, old_writer, staged) = match found {
        Ok(found) => found,
        Err(from) => {
            discard_failover(root, &at, &from)?;
            return out.reply(
                &json!({ "volume": volume, "service": service, "server": on, "discarded": true }),
                || {
                    crate::ui::stream(format!(
                        "Discarded the failover on {on}, which was already dropped. {service} mounts {from} again."
                    ));
                },
            ).map_err(Into::into);
        }
    };
    let discards = if staged.is_some() && old_writer.is_some() {
        " and discard it"
    } else {
        ""
    };
    match &old_writer {
        Some(writer) if writer.retired => asked(
            root,
            &format!(
                "Drop the failover of {service} on {on}{discards}? Nothing is lost: the copy on {on} never started. Then start {service} on {} with ployz volume start-anyway.",
                writer.on
            ),
            &format!("Dropping the failover of {service}"),
        )?,
        Some(writer) if writer.running => asked(
            root,
            &format!(
                "Drop the failover of {service} on {on}{discards}? {service} keeps running on {}. Nothing is lost: the copy on {on} never started.",
                writer.on
            ),
            &format!("Dropping the failover of {service}"),
        )?,
        Some(writer) => asked(
            root,
            &format!(
                "Drop the failover of {service} on {on}{discards}? Nothing is lost: the copy on {on} never started. Deploy next to start {service} on {} again.",
                writer.on
            ),
            &format!("Dropping the failover of {service}"),
        )?,
        None => asked(
            root,
            &format!(
                "Stop the old {service} on {on} for good? Its data stays there, read-only and not in use."
            ),
            &format!("Retiring the old {service}"),
        )?,
    }
    let signer = device_signer(root)?;
    let retired = runtime.block_on(async {
        let terms = crate::failover::retire_terms(
            &client,
            server,
            birth,
            (number, branch),
            old_writer.is_some(),
        )
        .await?;
        let (body, bundle) = RetireStep::drafted(&terms, SignerKey::Device(signer.public().into()))
            .map_err(Error::command)?;
        let step = Signed::proposed(
            &body,
            Signed::sign(&bundle, &signer).map_err(Error::command)?,
        )
        .map_err(Error::command)?;
        Ok::<_, Error>(crate::failover::retire(&client, step).await?)
    })?;
    let discarded = match (&old_writer, &staged) {
        (Some(_), Some(from)) => {
            discard_failover(root, &at, from)?;
            " and discarded it"
        }
        _ => "",
    };
    let rechecked = || {
        let mut said = String::new();
        if !retired.cleared.is_empty() {
            said.push_str(&format!(
                " {} can deploy {service} again.",
                retired.cleared.join(", ")
            ));
        }
        if retired.unasked {
            said.push_str(
                " Couldn't ask the servers it went past; each checks again at its next deploy.",
            );
        }
        if !retired.waiting.is_empty() {
            said.push_str(&format!(
                " {} didn't answer; each checks again at its next deploy.",
                retired.waiting.join(", ")
            ));
        }
        said
    };
    out.reply(
        &json!({ "volume": volume, "service": service, "server": on, "number": number, "cleared": retired.cleared, "waiting": retired.waiting, "unasked": retired.unasked, "discarded": !discarded.is_empty() }),
        || match &old_writer {
            Some(writer) if writer.retired => crate::ui::stream(format!(
                "Dropped the failover on {on}{discarded}. Start {service} on {} with ployz volume start-anyway.{}",
                writer.on,
                rechecked()
            )),
            Some(writer) if writer.running => crate::ui::stream(format!(
                "Dropped the failover on {on}{discarded}. {service} keeps running on {}.{}",
                writer.on,
                rechecked()
            )),
            Some(writer) => crate::ui::stream(format!(
                "Dropped the failover on {on}{discarded}. Deploy to start {service} on {} again.{}",
                writer.on,
                rechecked()
            )),
            None => crate::ui::stream(format!(
                "Retired the old {service} on {on}. It never starts there again."
            )),
        },
    ).map_err(Into::into)
}

fn staged_failover(
    listed: &[ployz_store::VolumeListing],
    restored: &VolumeName,
    origins: &[ployz_core::VolumeOrigin],
) -> Option<VolumeName> {
    let listing = listed
        .iter()
        .find(|listing| listing.volume.name == *restored && !listing.deployed)?;
    let restore = listing.restore.clone()?;
    let origin = ployz_core::VolumeOrigin::of(restore.birth.as_ref()?).ok()?;
    (!restore.moved && origins.contains(&origin)).then_some(restore.from?)
}

fn discard_failover(root: &ArgMatches, at: &Located, from: &VolumeName) -> Result<(), Error> {
    store::store(root)?.write(&failover_discard(
        &at.environment,
        &at.service,
        (&at.volume, from),
    )?)?;
    Ok(())
}

fn failover_discard(
    environment: &EnvironmentRef,
    service: &ServiceName,
    (restored, from): (&VolumeName, &VolumeName),
) -> Result<ployz_store::Batch, Error> {
    let discard = |path: String| -> Result<ployz_store::BatchCommand, Error> {
        Ok(ployz_store::BatchCommand::Discard(ployz_store::Discard {
            paths: Vec::new(),
            environment: environment.clone(),
            target: None,
            path: Some(ployz_store::SettingPath::parse(&path)?),
            version: None,
        }))
    };
    Ok(ployz_store::Batch {
        environment: environment.clone(),
        commands: vec![
            discard(format!("{service}.mounts.{restored}"))?,
            discard(format!("{service}.mounts.{from}"))?,
            discard(format!("volumes.{restored}"))?,
        ],
        expect: None,
    })
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
