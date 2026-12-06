//! `server joins`: the Servers waiting for a person to approve their join, as Ployz Cloud
//! reads them from the Cluster, each with the code `ployz device approve --join` takes.

use chrono::{DateTime, Utc};
use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{base, config_path};
use crate::cloud;
use crate::cloud::login::CredentialStore;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::Table;

pub(in crate::handlers) fn command(command: Command) -> Command {
    base(
        command,
        "List the Servers waiting for you to approve their join",
    )
}

#[derive(Deserialize, Serialize)]
struct Waiting {
    server: String,
    code: String,
    address: Option<String>,
    expires_at: DateTime<Utc>,
    trusts: Option<Trusts>,
}

/// The one key the Server takes an approval from, when its install command named one.
#[derive(Deserialize, Serialize)]
struct Trusts {
    kind: String,
    code: String,
}

pub(in crate::handlers) fn joins(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let config = config_path(leaf_matches(root))?;
    let runtime = runtime()?;
    let waiting = runtime.block_on(async {
        let credential = cloud::account::from_env(&CredentialStore::beside(&config)).await?;
        let ran = crate::published::run_on(
            &credential,
            "server_joins",
            json!({}),
            cloud::http::Carried::default(),
        )
        .await?;
        serde_json::from_value::<Vec<Waiting>>(ran.output).map_err(|_| {
            Error::coded(
                RpcErrorCode::Internal,
                "Ployz Cloud's answer didn't read. Update ployz and try again.",
            )
        })
    })?;
    let mut table = Table::new(
        ["SERVER", "JOIN CODE", "ADDRESS", "EXPIRES", "TRUSTS ONLY"],
        "No Servers are waiting to join.",
    );
    for join in &waiting {
        table.row([
            join.server.clone(),
            join.code.clone(),
            join.address.clone().unwrap_or_default(),
            join.expires_at.format("%Y-%m-%d %H:%M UTC").to_string(),
            join.trusts
                .as_ref()
                .map(|trusts| format!("{} {}", trusts.kind, trusts.code))
                .unwrap_or_default(),
        ]);
    }
    out.list(&json!({ "joins": waiting }), &table)
}
