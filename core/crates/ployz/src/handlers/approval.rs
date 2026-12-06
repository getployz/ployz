use std::collections::BTreeMap;

use clap::{ArgMatches, Command};
use ployz_core::authority::{RemovalApproval, RemovalTerms, SignerKey, Timestamp};
use ployz_core::{RpcErrorCode, ServiceName};
use ployz_store::{CommitSha, EnvironmentName, EnvironmentRef, ProjectName};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::store::store;
use super::{Error, config_path, leaf_matches, required, runtime};
use crate::cli::{base, positional};
use crate::cloud;
use crate::cloud::login::CredentialStore;
use crate::device::DeviceSigning;

pub(super) fn approve_command(command: Command) -> Command {
    base(
        command,
        "Approve a proposal with this computer's device key",
    )
    .long_about(
        "Approve a proposal with this computer's device key, which starts its first step. \
             A deploy in it is signed here, as ployz deploy signs one. It shows each step and \
             what it destroys and asks first; without a terminal, pass --yes. A deploy that \
             picks an older commit still asks at a terminal; without one, approve it in \
             Ployz Cloud.",
    )
    .arg(positional("proposal", true).help("The proposal's ID, from ployz approval ls"))
    .arg(crate::cli::yes("Approve without asking"))
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Draft,
    Presented,
    Approved,
    Denied,
}

#[derive(Deserialize)]
struct Shown {
    status: Status,
    place: String,
    steps: Vec<Step>,
    deploy: Option<Shipped>,
    statement: String,
    removes: Option<Removes>,
}

#[derive(Deserialize)]
struct Removes {
    machine: ployz_core::MachineId,
    operation: ployz_core::OperationId,
}

#[derive(Deserialize)]
struct Step {
    title: String,
    destroys: Vec<String>,
}

#[derive(Deserialize)]
struct Shipped {
    project: Option<ProjectName>,
    environment: Option<EnvironmentName>,
    services: Vec<ServiceName>,
    version: Option<String>,
    at: BTreeMap<ServiceName, CommitSha>,
}

pub(super) fn approve(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let id = required(matches, "proposal")?;
    let config = config_path(matches)?;
    let runtime = runtime()?;
    let credential =
        runtime.block_on(cloud::account::from_env(&CredentialStore::beside(&config)))?;
    let shown = runtime.block_on(crate::published::run_on(
        &credential,
        "approval_show",
        json!({ "proposal": id }),
        cloud::http::Carried::default(),
    ))?;
    let shown: Shown = serde_json::from_value(shown.output).map_err(|_| {
        Error::coded(
            RpcErrorCode::Internal,
            "Ployz Cloud's proposal didn't read. Nothing was approved.",
        )
    })?;
    if shown.status != Status::Presented {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            "This proposal isn't waiting for approval. Nothing was approved.",
        ));
    }
    let signing = DeviceSigning::load(&crate::device::key::path(&config))?.ok_or_else(|| {
        Error::usage(
            "This computer has no device key to approve with. Approve it in Ployz Cloud. \
             Nothing was approved.",
        )
    })?;
    if !crate::yes::said(matches) {
        confirm(root, &id, &shown)?;
    }
    let mut approval = Map::new();
    approval.insert(
        "device".into(),
        json!(signing.sign_proposal(&shown.statement)),
    );
    if let Some(removes) = &shown.removes {
        let servers = super::server::servers(matches)?;
        let Some(cluster) =
            ployz_core::cluster_sealing_key(servers.iter().map(|observed| &observed.machine))
        else {
            return Err(Error::usage(
                "This computer can't read your cluster to sign the removal. Approve it in \
                 Ployz Cloud. Nothing was approved.",
            ));
        };
        let removal = signing.sign(&RemovalApproval::drafted(&RemovalTerms {
            cluster,
            machine: removes.machine,
            operation: removes.operation,
            issued_at: Timestamp::now(),
            signer: SignerKey::Device(signing.device_key()),
        }))?;
        approval.insert("removal".into(), json!(removal));
    }
    if let Some(deploy) = &shown.deploy {
        let environment = EnvironmentRef {
            project: deploy.project.clone(),
            environment: deploy.environment.clone(),
        };
        let store = store(root)?;
        let signed = super::deploy::approve::sign(
            matches,
            &store,
            (&environment, &deploy.services),
            &[],
            &deploy.at,
        )?;
        let Some(signed) = signed else {
            return Err(Error::usage(
                "This computer can't sign the deploy. Approve it in Ployz Cloud. Nothing was \
                 approved.",
            ));
        };
        if let Some(bound) = &deploy.version
            && *bound != signed.version
            && !bound.starts_with(&format!("{}:", signed.version))
        {
            return Err(Error::coded(
                RpcErrorCode::Conflict,
                "The deploy changed since the agent asked. Nothing was approved.",
            ));
        }
        approval.insert("versions".into(), json!(signed.versions));
        if let Some(rule) = signed.rule {
            approval.insert("rule".into(), json!(rule));
        }
        if !signed.selected.is_empty() {
            approval.insert("selected".into(), json!(signed.selected));
        }
    }
    let key = uuid::Uuid::new_v4().to_string();
    let decided = runtime.block_on(crate::published::run_on(
        &credential,
        "approval_approve",
        json!({ "proposal": id, "approval": Value::Object(approval).to_string() }),
        cloud::http::Carried::key(&key),
    ))?;
    out.done(
        &decided.output,
        format_args!(
            "{}",
            decided
                .message
                .as_deref()
                .unwrap_or("Approved. It's running.")
        ),
    )
}

fn confirm(root: &ArgMatches, id: &str, shown: &Shown) -> Result<(), Error> {
    crate::ui::confirm(
        &steps(&format!("Approve {id} in {}?", shown.place), shown),
        |why| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!("Approving {id} needs your yes, and {why}. Nothing was approved."),
            )
            .hint(crate::cli::Rerun::again(root).switch("yes"))
        },
        "Nothing was approved.",
    )
}

fn steps(heading: &str, shown: &Shown) -> String {
    let mut lines = vec![heading.to_owned()];
    for step in &shown.steps {
        lines.push(format!("  {}", step.title));
        lines.extend(step.destroys.iter().map(|loss| format!("    {loss}")));
    }
    lines.join("\n")
}
