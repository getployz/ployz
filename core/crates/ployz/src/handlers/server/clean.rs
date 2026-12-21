//! `server clean`: delete the Volumes of a Namespace that no Environment runs or stages,
//! such as one a teardown left half done. Their data goes to each Server's Trash.

use std::collections::BTreeSet;

use clap::{ArgMatches, Command};
use ployz_client::cluster_teardown::{SeenNamespaces, TeardownClientExt as _};
use ployz_client::deploy::lease::LeaseError;
use ployz_client::namespace_clean::{self, CleanError};
use ployz_core::{
    DeployOutcome, DockerVolumeId, ExecutionError, Hint, MachineId, Namespace,
    NamespaceObservation, RpcErrorCode,
};
use serde::Serialize;
use serde_json::json;

use crate::cli::{Rerun, base, value};
use crate::handlers::{Error, authoring, joined, leaf_matches, route, runtime};
use crate::ui::{self, Gaps, Table};

pub(crate) fn command(command: Command) -> Command {
    base(
        command,
        "Delete the Volumes of a Namespace no Environment runs; lists them without --namespace",
    )
    .long_about(
        "Delete the Volumes of a Namespace that no Environment runs or stages, such as one a \
         failed teardown left behind. Their data goes to each Server's Trash for 7 days. \
         Without --namespace, lists those Namespaces. It lists the Volumes and asks yes or no; \
         --yes answers it, and without a terminal or --yes it fails with exit 4. It refuses \
         while a Server doesn't answer, for a plain Docker volume, whose data would skip the \
         Trash, and when the Namespace changed since you said yes.",
    )
    .arg(
        value("namespace", None)
            .value_name("NAMESPACE")
            .help("The Namespace to remove; without it, lists them"),
    )
    .arg(crate::cli::yes("Remove it without asking").requires("namespace"))
}

/// A Namespace no Environment runs or stages, and the Volumes cleaning it deletes.
#[derive(Serialize)]
struct Stray {
    namespace: Namespace,
    volumes: Vec<DockerVolumeId>,
}

impl From<&NamespaceObservation> for Stray {
    fn from(observed: &NamespaceObservation) -> Self {
        Self {
            namespace: observed.name.clone(),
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
    /// The Volumes it deleted, now in their Server's Trash.
    removed: Vec<DockerVolumeId>,
    /// Servers where another run's steps may have run inside this one.
    partial: BTreeSet<MachineId>,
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
    let (mut client, mut seen, held, live_gaps) = runtime.block_on(async {
        let mut client = route::connect(matches, context).await?;
        let (listed, live_gaps) = authoring::environments_on(matches, context, &mut client).await?;
        let seen = client.namespaces().await?;
        let held: BTreeSet<Namespace> = listed.into_iter().map(|listed| listed.namespace).collect();
        Ok::<_, Error>((client, seen, held, live_gaps))
    })?;
    // A Server that missed either read could run a Service in a Namespace that looks stray.
    seen.gaps.extend(&live_gaps.failures, &live_gaps.omitted);
    let complete = seen.gaps.is_complete();
    let Some(namespace) = named else {
        return list(root, &seen, &held, out);
    };
    let stray = Stray::from(judge(&namespace, &seen, &held, complete)?);
    crate::yes::ask(
        matches,
        &deletes(&stray, &seen.gaps),
        &format!("Remove Namespace {namespace}?"),
        "Nothing removed.",
        again(root, &namespace),
    )?;
    // Exactly what the person saw and said yes to, under a lease no Deploy shares.
    let shown: BTreeSet<DockerVolumeId> = stray.volumes.iter().cloned().collect();
    let cleaned = runtime
        .block_on(async {
            let token = crate::cancellation::on_ctrl_c();
            namespace_clean::clean(&mut client, &namespace, &shown, &token).await
        })
        .map_err(|error| refused(&namespace, error))?;
    let finished = matches!(cleaned.outcome, DeployOutcome::Success { .. });
    let report = Cleaned {
        namespace,
        removed: cleaned.removed,
        partial: cleaned.partial,
        outcome: cleaned.outcome,
    };
    let gaps = &seen.gaps;
    let done = out.reply(&report, || {
        let namespace = &report.namespace;
        match (finished, report.removed.as_slice()) {
            (true, _) => ui::stream(format_args!(
                "Removed Namespace {namespace}. Its Volumes are in the Trash for 7 days: \
                 ployz volume trash ls --server SERVER"
            )),
            (false, []) => ui::stream(format_args!(
                "Removing Namespace {namespace} didn't finish, and no Volume was deleted; run the same command again."
            )),
            (false, removed) => ui::stream(format_args!(
                "Removing Namespace {namespace} didn't finish; run the same command again. In the Trash now: {}.",
                volume_names(removed, gaps)
            )),
        }
        if !report.partial.is_empty() {
            let servers: Vec<String> = (report.partial.iter())
                .map(|machine| gaps.name(machine))
                .collect();
            ui::warn(format!(
                "Another deploy may have run in {namespace} on {} while this ran.",
                joined(&servers)
            ));
        }
    })?;
    match finished && report.partial.is_empty() {
        true => Ok(done),
        false => Err(Error::partial()),
    }
}

/// Why the clean changed nothing.
fn refused(namespace: &Namespace, error: CleanError) -> Error {
    let unavailable = |message: String| {
        Error::detailed(
            RpcErrorCode::Unavailable,
            message,
            json!({ "namespace": namespace }),
        )
    };
    match error {
        CleanError::Changed => Error::detailed(
            RpcErrorCode::Conflict,
            format!(
                "{namespace} changed since you said yes. Nothing removed; run the command again to see it now."
            ),
            json!({ "namespace": namespace }),
        ),
        CleanError::Lease(LeaseError::Held { .. }) => unavailable(format!(
            "A deploy is running in {namespace}. Nothing removed."
        )),
        CleanError::Unreached { .. } => unavailable(format!(
            "A Server that holds a Volume of {namespace} didn't answer. Nothing removed."
        )),
        CleanError::Incomplete => unavailable(format!(
            "Some Servers didn't answer, so {namespace} may still run there. Nothing removed."
        )),
        CleanError::Lease(LeaseError::Refused { source, .. }) | CleanError::Read(source) => {
            Error::from(source)
        }
    }
}

/// Every Namespace the Servers hold only Volumes in, which no Environment runs or stages.
fn strays<'a>(
    seen: &'a SeenNamespaces,
    held: &'a BTreeSet<Namespace>,
) -> impl Iterator<Item = &'a NamespaceObservation> {
    (seen.namespaces.iter()).filter(|observed| !runs(observed, held))
}

/// Whether `observed` runs or stages anything: a Namespace with a container runs it.
fn runs(observed: &NamespaceObservation, held: &BTreeSet<Namespace>) -> bool {
    held.contains(&observed.name) || !observed.services.is_empty()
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
        ["NAMESPACE", "VOLUMES"],
        "Every Namespace on the Servers that answered runs or is staged.",
    );
    for stray in &strays {
        table.row([
            stray.namespace.to_string(),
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
    let found = seen
        .namespaces
        .iter()
        .find(|observed| &observed.name == namespace);
    if held.contains(namespace) || found.is_some_and(|found| runs(found, held)) {
        return Err(Error::detailed(
            RpcErrorCode::Conflict,
            format!(
                "{namespace} runs Services or has staged changes, so it isn't stray. Nothing removed."
            ),
            json!({ "namespace": namespace }),
        )
        .hint(Hint::Next("ployz env ls".into())));
    }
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

/// What cleaning `stray` deletes, a line each.
fn deletes(stray: &Stray, gaps: &Gaps) -> Vec<String> {
    (stray.volumes.iter())
        .map(|volume| {
            format!(
                "Volume {} goes to the Trash for 7 days.",
                on_server(volume, gaps)
            )
        })
        .collect()
}

/// This command removing `namespace`.
fn again(root: &ArgMatches, namespace: &Namespace) -> Rerun {
    Rerun::again(root).set("namespace", namespace.as_str())
}

fn on_server(volume: &DockerVolumeId, gaps: &Gaps) -> String {
    format!("{} on {}", volume.name, gaps.name(&volume.machine_id))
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
