use clap::parser::ValueSource;
use clap::{ArgMatches, Command};
use ployz_core::{
    DockerVolumeName, Hint, MachineName, MachineTarget, RpcError, RpcErrorCode, ServiceSelector,
    ServiceVolumeReference,
};
use ployz_store::{VolumeId, VolumeName, VolumeQuery, VolumeSummary, VolumesQuery};

use crate::cli::{base, positional, value};
use crate::deploy::Approvals;
use crate::drain::Unconfirmed;
use crate::handlers::{Error, leaf_matches, route, runtime, store};
use crate::service_move::{MoveRefusal, OldCopy, ServiceMoveReport};

pub(in crate::handlers) fn move_copy(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let namespace = super::super::operator::scope(root)?;
    let typed = leaf
        .get_one::<String>("service")
        .ok_or_else(|| Error::usage("a Service is required"))?;
    let service = super::super::operator::current(
        ServiceSelector::parse(typed.as_str())?,
        namespace.as_ref(),
    )?;
    let to = MachineTarget::parse(
        leaf.get_one::<String>("to")
            .ok_or_else(|| Error::usage("--to is required"))?,
    )?;
    let from = leaf
        .get_one::<String>("from")
        .map(MachineTarget::parse)
        .transpose()?;
    let signed_versions = store::reachable(root)?.map(|store| store.into_backend().kept_versions());
    let context = leaf.get_one::<String>("context").map(String::as_str);
    let moved = runtime()?.block_on(async {
        let mut client = route::connect(leaf, context).await?;
        let Some(signed_versions) = signed_versions else {
            return Ok::<_, Error>(Err(client.check_move(&service, &to, from.as_ref()).await));
        };
        let cancellation = crate::cancellation::on_ctrl_c();
        Ok(client
            .move_copy(
                &service,
                &to,
                from.as_ref(),
                Approvals::kept(signed_versions),
                &cancellation,
            )
            .await)
    })?;
    match moved {
        Ok(report) => render(&report, out),
        Err(refusal) => Err(refused(root, refusal)),
    }
}

fn volume_named(root: &ArgMatches, reference: &ServiceVolumeReference) -> Option<VolumeName> {
    let store = store::reachable(root).ok()??;
    let environment = store::environment(leaf_matches(root)).ok()?;
    let listed = store
        .read(&VolumesQuery {
            environment: environment.clone(),
        })
        .ok()?;
    movable_name(
        listed.volumes.iter().map(|listing| &listing.volume),
        reference,
        |name| {
            store
                .read(&VolumeQuery {
                    environment,
                    volume: name.clone(),
                })
                .ok()
                .map(|view| view.volume.volume.id)
        },
    )
}

/// The name of the Volume mounted as `reference`, found by its ID, when `ployz volume move`
/// given that name (`resolves`) picks that same Volume.
pub(super) fn movable_name<'a>(
    volumes: impl IntoIterator<Item = &'a VolumeSummary>,
    reference: &ServiceVolumeReference,
    resolves: impl FnOnce(&VolumeName) -> Option<VolumeId>,
) -> Option<VolumeName> {
    let mounted = volumes.into_iter().find(|volume| {
        DockerVolumeName::for_resource(volume.id.as_str())
            .is_ok_and(|resource| resource.as_str() == reference.as_str())
    })?;
    (resolves(&mounted.name)? == mounted.id).then(|| mounted.name.clone())
}

pub(super) fn volume_move_line(
    matches: &ArgMatches,
    volume: &VolumeName,
    to: &MachineName,
) -> String {
    let mut words = vec!["volume", "move", volume.as_str(), "--to", to.as_str()];
    for flag in ["project", "env"] {
        if matches.value_source(flag) == Some(ValueSource::CommandLine)
            && let Some(value) = matches.get_one::<String>(flag)
        {
            words.extend([
                if flag == "project" {
                    "--project"
                } else {
                    "--env"
                },
                value,
            ]);
        }
    }
    crate::cli::rerun(matches, &words)
}

fn refused(root: &ArgMatches, refusal: MoveRefusal) -> Error {
    let matches = leaf_matches(root);
    match refusal {
        MoveRefusal::Connect(error) => error.into(),
        MoveRefusal::Volume {
            service,
            volume,
            to,
        } => match volume_named(root, &volume) {
            Some(name) => {
                let refused = Error::from(RpcError::new(
                    RpcErrorCode::Conflict,
                    format!(
                        "{service} mounts volume {name}, so its copy stays with it; move the volume instead"
                    ),
                ));
                match &to {
                    Some(to) => refused.hint(Hint::Next(volume_move_line(matches, &name, to))),
                    None => refused,
                }
            }
            None => RpcError::from(MoveRefusal::Volume {
                service,
                volume,
                to,
            })
            .into(),
        },
        refusal @ MoveRefusal::SignedOut { .. } => Error::from(RpcError::from(refusal))
            .hint(Hint::Next(crate::cli::rerun(matches, &["login"]))),
        refusal @ (MoveRefusal::Service(_)
        | MoveRefusal::Server(_)
        | MoveRefusal::System { .. }
        | MoveRefusal::Global { .. }
        | MoveRefusal::BindMount { .. }
        | MoveRefusal::WhichCopy { .. }
        | MoveRefusal::NoCopy { .. }
        | MoveRefusal::SameServer { .. }
        | MoveRefusal::TakesNoServices { .. }
        | MoveRefusal::OutsideRows { .. }
        | MoveRefusal::OutsideRegions { .. }
        | MoveRefusal::Stays { .. }
        | MoveRefusal::DoesNotFit { .. }
        | MoveRefusal::Failed { .. }
        | MoveRefusal::Cancelled) => RpcError::from(refusal).into(),
    }
}

fn render(report: &ServiceMoveReport, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let service = &report.service;
    let (from, to) = (&report.from.name, &report.to.name);
    let unconfirmed = |unconfirmed: &Unconfirmed, old: String| {
        format!(
            "{service}  handoff to {to} not confirmed ({}). {old}",
            not_confirmed(unconfirmed)
        )
    };
    let done = out.reply(report, || {
        crate::ui::stream(match &report.old {
            OldCopy::Stopped => format!("{service}  moved to {to}, old copy stopped  done"),
            OldCopy::Running { unconfirmed } => format!(
                "{service}  moved to {to}, old copy left running on {from} ({}). The next deploy cleans it up.",
                not_confirmed(unconfirmed)
            ),
            OldCopy::In { unconfirmed: why } => unconfirmed(
                why,
                format!("The old copy still serves on {from}; run the move again to finish it."),
            ),
            OldCopy::NotRouted { unconfirmed: why } => unconfirmed(
                why,
                format!(
                    "The old copy on {from} is out of routing but not removed; run the move again to finish it."
                ),
            ),
            OldCopy::Gone { unconfirmed: why } => {
                unconfirmed(why, format!("The old copy on {from} is gone."))
            }
            OldCopy::Unread { unconfirmed: why } => unconfirmed(
                why,
                format!("The old copy on {from} couldn't be read; run the move again."),
            ),
        });
        if let Some(avoids) = &report.avoids {
            crate::ui::note(format!(
                "{service} avoids {avoids}; its copy went to {to} anyway"
            ));
        }
    })?;
    match report.old {
        OldCopy::Stopped => Ok(done),
        OldCopy::Running { .. } => Err(Error::unavailable(format!(
            "the old copy of {service} is still on {from}."
        ))),
        OldCopy::In { .. }
        | OldCopy::NotRouted { .. }
        | OldCopy::Gone { .. }
        | OldCopy::Unread { .. } => Err(Error::unavailable(format!(
            "the move of {service} to {to} isn't confirmed."
        ))),
    }
}

fn not_confirmed(unconfirmed: &Unconfirmed) -> String {
    match unconfirmed {
        Unconfirmed::Proxies { servers } => {
            let names = servers
                .iter()
                .map(|server| server.name.to_string())
                .collect::<Vec<_>>();
            if let [one] = names.as_slice() {
                format!("proxy on {one} did not confirm")
            } else {
                format!("proxies on {} did not confirm", names.join(", "))
            }
        }
        Unconfirmed::Cancelled => "the move was cancelled before it confirmed".to_owned(),
        Unconfirmed::Failed { detail } => detail.clone(),
    }
}

pub(in crate::handlers) fn move_command(command: Command) -> Command {
    store::scoped(base(
        command,
        "Move one copy of a Service to another Server: the new copy serves before the old one stops",
    ))
    .long_about("Start one copy of a replicated Service on --to from the image its copy runs, switch traffic to it, then stop the old copy. --from names the Server to take the copy from, and is needed only when the Service runs on more than one. Nothing is pinned: the next deploy spreads copies as it always does, and may move this one again. Ctrl-C removes the new copy only until the move asks its Server to put it In; after that both copies can be left In, and running the move again finishes it. A Service that mounts a volume moves with its volume: ployz volume move.")
    .arg(positional("service", true).help("Service name"))
    .arg(value("to", None).required(true).help("Server to move the copy to"))
    .arg(value("from", None).help("Server to take the copy from, when the Service runs on several"))
}
