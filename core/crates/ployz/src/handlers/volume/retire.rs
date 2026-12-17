use std::collections::BTreeSet;

use clap::{ArgMatches, Command};
use ployz_core::{
    DeployWarning, MachineId, MachineObservation, Namespace, RpcErrorCode, ServiceName,
    authority::{RetireStep, Signed, SignerKey},
};
use ployz_store::{EnvironmentRef, VolumeName, VolumeQuery};
use serde_json::json;

use super::restore::docker_volume;
use super::snapshot::{context, device_signer};
use crate::cli::{Rerun, positional, value};
use crate::handlers::{Error, leaf_matches, store};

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
    service: ServiceName,
    environment: EnvironmentRef,
    listed: ployz_store::VolumesView,
}

fn located(root: &ArgMatches) -> Result<Located, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let view = store.read(&VolumeQuery {
        environment: environment.clone(),
        volume: volume.clone(),
    })?;
    let (namespace, _) = docker_volume(&store, &volume, &view.volume.volume.id, &view.environment)?;
    let listed = store.read(&ployz_store::VolumesQuery {
        environment: environment.clone(),
    })?;
    let service = only_service(&volume, crate::failover::mounting(&volume, &listed.volumes))?;
    Ok(Located {
        volume,
        namespace,
        service,
        environment,
        listed,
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
            format!("No service mounts {volume}, so there's nothing to retire."),
        )),
        (Some(_), Some(_)) => Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "More than one service mounts {volume}, so Ployz can't tell which old copy to retire."
            ),
        )),
    }
}

fn named(machines: &[MachineObservation], target: &str) -> Result<MachineId, Error> {
    let target = ployz_core::MachineTarget::parse(target)?;
    Ok(crate::cluster::visible_machine(&target, machines)?
        .machine
        .id)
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
                "Drop the failover of {service} on {on}{discards}? Nothing is lost: the copy on {on} never started. Its copy on {} was retired, so recover {service} from a backup as a new Volume afterwards.",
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
                "Dropped the failover on {on}{discarded}. Its copy on {} was retired, so {service} can't start there again. Find a backup with ployz backup list and recover it as a new Volume with ployz volume restore --backup DIGEST --into NAME.{}",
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
#[path = "retire_tests.rs"]
mod tests;
