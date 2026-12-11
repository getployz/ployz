use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_core::authority::{RemovalApproval, RemovalTerms, SignerKey, Timestamp};
use serde::Deserialize;
use serde_json::{Map, Value, json};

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
             It shows each step and what it destroys and asks first; without a terminal, pass \
             --yes.",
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
        let servers = super::server::servers(matches).unwrap_or_default();
        if let Some(cluster) =
            ployz_core::cluster_sealing_key(servers.iter().map(|observed| &observed.machine))
        {
            let removal = signing.sign(&RemovalApproval::drafted(&RemovalTerms {
                cluster,
                machine: removes.machine,
                operation: removes.operation,
                issued_at: Timestamp::now(),
                signer: SignerKey::Device(signing.device_key()),
            }))?;
            approval.insert("removal".into(), json!(removal));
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
    .map_err(Into::into)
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
