//! `server clean`: remove a Namespace the Servers hold Containers or Volumes in that no
//! Environment runs or stages, such as one a teardown left half done. Its Volumes' data
//! goes to each Server's Trash.

use std::collections::BTreeSet;

use clap::{ArgMatches, Command};
use ployz_client::cluster_teardown::{SeenNamespaces, TeardownClientExt as _};
use ployz_client::deploy::{DeployClientExt as _, VolumeFate};
use ployz_core::{
    DataLoss, DeployOutcome, DockerVolumeId, ExecutionError, Hint, Namespace, NamespaceObservation,
    RpcErrorCode, ServiceName, UnconfirmedDataLoss,
};
use serde::Serialize;
use serde_json::json;

use crate::cli::{Rerun, base, value};
use crate::handlers::{Error, authoring, joined, leaf_matches, route, runtime};
use crate::ui::{self, Gaps, Table};

pub(crate) fn command(command: Command) -> Command {
    base(
        command,
        "Remove a Namespace your Servers hold that no Environment runs; lists them without --namespace",
    )
    .long_about(
        "Remove a Namespace your Servers hold containers or Volumes in that no Environment \
         runs or stages, such as one a failed teardown left behind: its containers, and its \
         Volumes, whose data goes to each Server's Trash for 7 days. Without --namespace, \
         lists those Namespaces. It lists what goes and asks yes or no; --yes answers it, and \
         without a terminal or --yes it fails with exit 4. It refuses while a Server doesn't \
         answer, and for a plain Docker volume, whose data would skip the Trash.",
    )
    .arg(
        value("namespace", None)
            .value_name("NAMESPACE")
            .help("The Namespace to remove; without it, lists them"),
    )
    .arg(crate::cli::yes("Remove it without asking").requires("namespace"))
}

/// A Namespace no Environment runs or stages, and what removing it takes.
#[derive(Serialize)]
struct Stray {
    namespace: Namespace,
    services: Vec<ServiceName>,
    volumes: Vec<DockerVolumeId>,
}

impl From<&NamespaceObservation> for Stray {
    fn from(observed: &NamespaceObservation) -> Self {
        let services: BTreeSet<_> = (observed.services.iter())
            .map(|service| service.name.clone())
            .collect();
        Self {
            namespace: observed.name.clone(),
            services: services.into_iter().collect(),
            volumes: observed.volumes.clone(),
        }
    }
}

/// What `server clean` with no Namespace lists.
#[derive(Serialize)]
struct Report<'a> {
    namespaces: &'a [Stray],
    next: Option<String>,
    #[serde(flatten)]
    gaps: &'a Gaps,
}

/// What a clean removed.
#[derive(Serialize)]
struct Cleaned {
    namespace: Namespace,
    volumes: Vec<DockerVolumeId>,
    outcome: DeployOutcome<ExecutionError>,
}

pub(crate) fn clean(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let named = matches
        .get_one::<String>("namespace")
        .map(|name| {
            Namespace::parse(name.as_str()).map_err(|_| {
                Error::usage(
                    "Expected a Namespace: up to 63 lowercase letters, digits and -, starting and ending with a letter or digit",
                )
            })
        })
        .transpose()?;
    let context = matches.get_one::<String>("context").map(String::as_str);
    let runtime = runtime()?;
    let (mut client, seen, held, live_gaps) = runtime.block_on(async {
        let mut client = route::connect(matches, context).await?;
        let (listed, live_gaps) = authoring::environments_on(matches, context, &mut client).await?;
        let seen = client.namespaces().await?;
        let held: BTreeSet<Namespace> = listed.into_iter().map(|listed| listed.namespace).collect();
        Ok::<_, Error>((client, seen, held, live_gaps))
    })?;
    let complete = seen.gaps.is_complete() && live_gaps.is_complete();
    let Some(namespace) = named else {
        return list(root, &seen, &held, out);
    };
    let stray = Stray::from(judge(&namespace, &seen, &held, complete)?);
    let retry = again(root, &namespace);
    let loss = runtime
        .block_on(client.data_loss_if_namespace_destroyed(&namespace, VolumeFate::Destroy))?;
    crate::yes::ask(
        matches,
        &removes(&stray, &seen.gaps),
        &format!("Remove Namespace {namespace}?"),
        "Nothing removed.",
        retry,
    )?;
    let confirmation = loss
        .confirm_names(loss.data_loss.iter().map(DataLoss::name))
        .map_err(UnconfirmedDataLoss::into_rpc_error)?;
    let outcome = runtime.block_on(async {
        let token = crate::cancellation::on_ctrl_c();
        client
            .destroy_namespace(&namespace, &confirmation, VolumeFate::Destroy, &token, None)
            .await
    })?;
    let removed = matches!(outcome, DeployOutcome::Success { .. });
    let report = Cleaned {
        namespace,
        volumes: stray.volumes,
        outcome,
    };
    let done = out.reply(&report, || match (removed, report.volumes.len()) {
        (true, 0) => ui::stream(format_args!("Removed Namespace {}.", report.namespace)),
        (true, _) => ui::stream(format_args!(
            "Removed Namespace {}. Its Volumes are in the Trash for 7 days: \
             ployz volume trash ls --server SERVER",
            report.namespace
        )),
        (false, _) => ui::stream(format_args!(
            "Removing Namespace {} didn't finish; run the same command again.",
            report.namespace
        )),
    })?;
    match removed {
        true => Ok(done),
        false => Err(Error::partial()),
    }
}

/// Every Namespace the Servers hold that no Environment runs or stages.
fn strays<'a>(
    seen: &'a SeenNamespaces,
    held: &'a BTreeSet<Namespace>,
) -> impl Iterator<Item = &'a NamespaceObservation> {
    (seen.namespaces.iter()).filter(|observed| !held.contains(&observed.name))
}

fn list(
    root: &ArgMatches,
    seen: &SeenNamespaces,
    held: &BTreeSet<Namespace>,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let strays: Vec<Stray> = strays(seen, held).map(Stray::from).collect();
    let next = strays
        .first()
        .map(|first| again(root, &first.namespace).line());
    let mut table = Table::new(
        ["NAMESPACE", "SERVICES", "VOLUMES"],
        "Every Namespace on the Servers that answered runs or is staged.",
    );
    for stray in &strays {
        table.row([
            stray.namespace.to_string(),
            names_or_none(&stray.services),
            volume_names(&stray.volumes, &seen.gaps),
        ]);
    }
    seen.gaps.warn();
    let report = Report {
        namespaces: &strays,
        next: next.clone(),
        gaps: &seen.gaps,
    };
    let done = out.reply(&report, || {
        ui::rows(&table);
        if let Some(next) = next {
            ui::hint(&Hint::Next(next));
        }
    })?;
    seen.gaps.outcome().map(|()| done).map_err(Into::into)
}

/// What cleaning `namespace` removes, or why it refuses. `complete` is whether every Server
/// answered both reads: a silent one could run a Service in it.
fn judge<'a>(
    namespace: &Namespace,
    seen: &'a SeenNamespaces,
    held: &BTreeSet<Namespace>,
    complete: bool,
) -> Result<&'a NamespaceObservation, Error> {
    if namespace.is_system() {
        return Err(Error::usage(format!(
            "{namespace} is Ployz's own Namespace. Nothing removed."
        )));
    }
    if held.contains(namespace) {
        return Err(Error::detailed(
            RpcErrorCode::Conflict,
            format!(
                "{namespace} runs Services or has staged changes, so it isn't stray. Nothing removed."
            ),
            json!({ "namespace": namespace }),
        )
        .hint(Hint::Next("ployz env ls".into())));
    }
    let found = seen
        .namespaces
        .iter()
        .find(|observed| &observed.name == namespace);
    let found = match (found, complete) {
        (Some(found), true) => found,
        (None, true) => {
            return Err(Error::not_found(format!(
                "No Server holds Namespace {namespace}."
            )));
        }
        (_, false) => {
            return Err(Error::detailed(
                RpcErrorCode::Unavailable,
                format!(
                    "Some Servers didn't answer, so {namespace} may still run there. Nothing removed."
                ),
                json!({ "namespace": namespace }),
            ));
        }
    };
    let untrashed: Vec<&DockerVolumeId> = (found.volumes.iter())
        .filter(|volume| seen.untrashed.contains(*volume))
        .collect();
    if !untrashed.is_empty() {
        let names: Vec<String> = (untrashed.iter())
            .map(|volume| on_server(volume, &seen.gaps))
            .collect();
        return Err(Error::detailed(
            RpcErrorCode::Conflict,
            format!(
                "{namespace} holds plain Docker volumes, which skip the Trash: {}. Nothing removed.",
                joined(&names)
            ),
            json!({ "namespace": namespace, "volumes": untrashed }),
        ));
    }
    Ok(found)
}

/// What removing `stray` does, a line each.
fn removes(stray: &Stray, gaps: &Gaps) -> Vec<String> {
    let containers = match stray.services.as_slice() {
        [] => None,
        services => Some(format!(
            "The containers of {} are removed.",
            joined(services)
        )),
    };
    containers
        .into_iter()
        .chain(stray.volumes.iter().map(|volume| {
            format!(
                "Volume {} goes to the Trash for 7 days.",
                on_server(volume, gaps)
            )
        }))
        .collect()
}

/// This command removing `namespace`.
fn again(root: &ArgMatches, namespace: &Namespace) -> Rerun {
    Rerun::again(root).set("namespace", namespace.as_str())
}

fn on_server(volume: &DockerVolumeId, gaps: &Gaps) -> String {
    format!("{} on {}", volume.name, gaps.name(&volume.machine_id))
}

fn names_or_none(services: &[ServiceName]) -> String {
    match services {
        [] => "(none)".to_owned(),
        services => joined(services),
    }
}

fn volume_names(volumes: &[DockerVolumeId], gaps: &Gaps) -> String {
    match volumes {
        [] => "(none)".to_owned(),
        volumes => joined(
            &volumes
                .iter()
                .map(|volume| on_server(volume, gaps))
                .collect::<Vec<_>>(),
        ),
    }
}

#[cfg(test)]
#[path = "clean_tests.rs"]
mod tests;
