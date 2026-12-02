use clap::{ArgMatches, Command};
use ployz_core::{DeployOutcome, DockerVolumeId, Hint, Namespace, RpcErrorCode};
use ployz_store::{NamespacesQuery, OwnedNamespace};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::{Error, leaf_matches, runtime, store};
use crate::cli::{Rerun, base, value};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::deploy::VolumeFate;
use crate::ui::Table;

pub(crate) fn command(command: Command) -> Command {
    base(command, "Remove a Namespace on your Servers that isn't in any Project; lists them without --namespace",
    )
    .long_about(
        "Remove a Namespace the Servers run that no Environment owns, such as one a failed \
         teardown left behind: its containers, and its Volumes with their data. Without \
         --namespace, lists those Namespaces. It lists the Volumes whose data goes and asks \
         yes or no; --yes answers it, and without a terminal or --yes it fails with exit 4. \
         Signed in to Cloud without --context or --connect, Cloud removes it once you say yes.",
    )
    .arg(
        value("namespace", None)
            .value_name("NAMESPACE")
            .help("The Namespace to remove; without it, lists them"),
    )
    .arg(crate::cli::yes("Remove it without asking").requires("namespace"))
}

/// A Namespace no Environment owns, and what removing it takes.
#[derive(Serialize)]
struct Unowned {
    namespace: Namespace,
    services: Vec<ployz_core::ServiceName>,
    volumes: Vec<DockerVolumeId>,
}

/// What `server clean` with no Namespace lists.
#[derive(Serialize)]
struct Report<'a> {
    namespaces: &'a [Unowned],
    next: Option<String>,
    #[serde(flatten)]
    gaps: &'a crate::ui::Gaps,
}

/// What a clean removed.
#[derive(Serialize)]
struct Cleaned {
    namespace: Namespace,
    volumes: Vec<DockerVolumeId>,
    outcome: DeployOutcome<ployz_core::ExecutionError>,
}

pub(crate) fn clean(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let named = matches
        .get_one::<String>("namespace")
        .map(|name| {
            Namespace::parse(name.as_str())
                .map_err(|_| Error::usage("Expected a Namespace: up to 63 lowercase letters, digits and -, starting and ending with a letter or digit"))
        })
        .transpose()?;
    if let Some(namespace) = &named {
        let runtime = runtime()?;
        if let Some(credential) = super::super::route::cloud_runs(&runtime, matches)? {
            return through_cloud(&runtime, root, &credential, namespace, out);
        }
    }
    let store = store::store(root)?;
    let context = matches.get_one::<String>("context").map(String::as_str);
    // Ownership comes from the signed-in Organization, so the Servers read must be
    // that Organization's: another Cluster's owned Namespaces would read as stray.
    if matches!(store.backend(), store::Backend::Cloud(..))
        && super::super::route::names_cluster(matches)
    {
        return Err(Error::usage(
            "server clean reads your Organization's Servers; drop --context and --connect",
        ));
    }
    let owned = store.read(&NamespacesQuery {})?.namespaces;
    let runtime = runtime()?;
    let mut client = runtime.block_on(super::super::route::connect(matches, context))?;
    let (observed, gaps) = runtime.block_on(client.namespaces())?;
    let unowned = observed
        .into_iter()
        .filter(|namespace| owner(&owned, &namespace.name).is_none())
        .map(|observed| Unowned {
            namespace: observed.name,
            services: observed
                .services
                .iter()
                .map(|service| service.name.clone())
                .collect(),
            volumes: observed.volumes,
        });
    let Some(namespace) = named else {
        let unowned: Vec<_> = unowned.collect();
        let next = unowned
            .first()
            .map(|first| retry(root, &first.namespace).line());
        let report = Report {
            namespaces: &unowned,
            next: next.clone(),
            gaps: &gaps,
        };
        let mut table = Table::new(
            ["NAMESPACE", "SERVICES", "VOLUMES"],
            "Every Namespace on the Servers that answered is in a Project.",
        );
        for namespace in &unowned {
            table.row([
                namespace.namespace.to_string(),
                super::super::joined(&namespace.services),
                volume_names(&namespace.volumes),
            ]);
        }
        gaps.warn();
        let done = out.reply(&report, || {
            crate::ui::rows(&table);
            if let Some(next) = next.clone() {
                crate::ui::hint(&Hint::Next(next));
            }
        })?;
        return gaps.outcome().map(|()| done);
    };
    if let Some(owner) = owner(&owned, &namespace) {
        return Err(Error::detailed(
            RpcErrorCode::Conflict,
            format!(
                "{namespace} runs {}/{}: remove that Environment instead",
                owner.project, owner.environment
            ),
            json!({
                "namespace": namespace,
                "project": owner.project,
                "environment": owner.environment,
            }),
        )
        .hint(Hint::Next(shell_words::join([
            "ployz",
            "env",
            "rm",
            owner.environment.as_str(),
            "--project",
            owner.project.as_str(),
        ]))));
    }
    let Some(found) = unowned
        .into_iter()
        .find(|unowned| unowned.namespace == namespace)
    else {
        if gaps.failures.is_empty() && gaps.omitted.is_empty() {
            return Err(Error::not_found(format!(
                "No Server runs Namespace {namespace}"
            )));
        }
        return out.fanout("namespace", &None::<()>, &gaps, || {
            crate::ui::stream(format_args!(
                "Namespace {namespace} isn't on the Servers that answered, but some didn't; \
                 run the same command again."
            ));
        });
    };
    let next = retry(root, &namespace);
    crate::yes::ask(
        matches,
        &deletes(&found.volumes),
        &format!("Remove Namespace {namespace}?"),
        "Nothing removed.",
        next,
    )?;
    let (volumes, outcome) = runtime.block_on(async {
        let token = crate::cancellation::on_ctrl_c();
        // ponytail: the loss confirmed is the one observed now, which the question
        // named a moment ago; bind the yes to those Volumes if Volumes ever appear in
        // an orphaned Namespace between the two.
        let loss = client
            .data_loss_if_namespace_destroyed(&namespace, VolumeFate::Destroy)
            .await?;
        let confirmation = loss
            .confirm_names(loss.data_loss.iter().map(ployz_core::DataLoss::name))
            .map_err(ployz_core::UnconfirmedDataLoss::into_rpc_error)?;
        let volumes = loss
            .data_loss
            .into_iter()
            .map(|ployz_core::DataLoss::DockerVolume { id }| id)
            .collect::<Vec<_>>();
        let outcome = client
            .destroy_namespace(&namespace, &confirmation, VolumeFate::Destroy, &token, None)
            .await?;
        Ok::<_, ployz_core::RpcError>((volumes, outcome))
    })?;
    let removed = matches!(outcome, DeployOutcome::Success { .. });
    let report = Cleaned {
        namespace,
        volumes,
        outcome,
    };
    let done = out.reply(&report, || match removed {
        true => crate::ui::stream(format_args!(
            "Removed Namespace {} and the data of Volumes {}.",
            report.namespace,
            volume_names(&report.volumes)
        )),
        false => crate::ui::stream(format_args!(
            "Removing Namespace {} did not finish; run the same command again.",
            report.namespace
        )),
    })?;
    match removed {
        true => Ok(done),
        false => Err(Error::partial()),
    }
}

/// Have Cloud clean `namespace`, once the person says yes to what it deletes.
fn through_cloud(
    runtime: &tokio::runtime::Runtime,
    root: &ArgMatches,
    credential: &Credential,
    namespace: &Namespace,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let body = json!({});
    let key = uuid::Uuid::new_v4().to_string();
    let id = crate::yes::answered(leaf_matches(root), &retry(root, namespace), |approval| {
        runtime.block_on(cloud::account::start_run(
            credential,
            Method::POST,
            &format!("namespaces/{namespace}/clean"),
            &body,
            cloud::http::Carried {
                key: Some(&key),
                approval,
            },
        ))
    })?;
    #[derive(Deserialize)]
    struct Finished {
        volumes: Vec<String>,
    }
    let settled = runtime.block_on(cloud::account::follow_operation::<Finished>(
        credential,
        &format!("namespace-cleanups/{id}"),
        &format!("Removing Namespace {namespace}"),
    ))?;
    let volumes = settled.finished()?.volumes;
    let report = json!({ "namespace": namespace, "volumes": volumes });
    out.reply(&report, || match volumes.len() {
        0 => crate::ui::stream(format_args!("Removed Namespace {namespace}.")),
        1 => crate::ui::stream(format_args!(
            "Removed Namespace {namespace} and the data of its Volume."
        )),
        count => crate::ui::stream(format_args!(
            "Removed Namespace {namespace} and the data of its {count} Volumes."
        )),
    })
}

/// What removing a Namespace with `volumes` deletes, a line each.
fn deletes(volumes: &[DockerVolumeId]) -> Vec<String> {
    std::iter::once("It deletes its containers.".to_owned())
        .chain(
            volumes
                .iter()
                .map(|volume| format!("It deletes Volume {} and its data, for good.", volume.name)),
        )
        .collect()
}

fn owner<'a>(owned: &'a [OwnedNamespace], namespace: &Namespace) -> Option<&'a OwnedNamespace> {
    owned.iter().find(|owned| &owned.namespace == namespace)
}

/// This command removing `namespace`.
fn retry(root: &ArgMatches, namespace: &Namespace) -> Rerun {
    Rerun::again(root).set("namespace", namespace.as_str())
}

fn volume_names(volumes: &[DockerVolumeId]) -> String {
    if volumes.is_empty() {
        return "(none)".to_owned();
    }
    let names: Vec<_> = volumes.iter().map(|volume| &volume.name).collect();
    super::super::joined(&names)
}
