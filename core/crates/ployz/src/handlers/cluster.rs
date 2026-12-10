use clap::{ArgMatches, Command};
use ployz_core::{ClusterName, ClusterNamed, Hint};
use serde::Serialize;
use serde_json::json;

use super::{Error, leaf_matches, route, runtime};
use crate::cli::{base, positional};
use crate::cloud::account::Credential;
use crate::cloud::http::Carried;
use crate::cluster::name::{parse, read, set};
use crate::published;
use crate::ui;

pub(crate) fn group(command: Command) -> Command {
    command.about("Show the Cluster, and change its name, web traffic or Private Access")
}

pub(crate) fn name_command(command: Command) -> Command {
    base(command, "Show or set the Cluster's name")
        .long_about("Show or set the Cluster's name. A rename changes every Service's long private address, such as db.prod.acme.ployz.internal. Through Ployz Cloud, a rename asks yes or no first; --yes skips the ask.")
        .after_help(concat!(
            "Examples:\n",
            "  ployz cluster name\n",
            "  ployz cluster name acme"
        ))
        .arg(positional("name", false).help("The new name, such as acme"))
        .arg(crate::cli::yes("Rename without asking"))
}

#[derive(Serialize)]
struct Named {
    cluster: ClusterNamed,
}

pub(crate) fn name(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let given = leaf
        .get_one::<String>("name")
        .map(|name| parse(name))
        .transpose()?;
    let context = leaf.get_one::<String>("context").map(String::as_str);
    let runtime = runtime()?;
    if let Some(name) = &given
        && let Some(credential) = route::cloud_runs(&runtime, leaf)?
    {
        return through_cloud(&runtime, root, &credential, name, out);
    }
    runtime.block_on(async {
        let client = route::connect(leaf, context).await?;
        match given {
            Some(name) => {
                let named = set(&client, name).await?;
                let sentence = format!(
                    "Named the Cluster {}.",
                    named.name.as_ref().map_or("", ClusterName::as_str)
                );
                out.done(&Named { cluster: named }, sentence)
                    .map_err(Into::into)
            }
            None => {
                let named = read(&client).await?;
                let shown = named.name.clone();
                out.reply(&Named { cluster: named }, || match shown {
                    Some(name) => ui::stream(name),
                    None => {
                        ui::note("This Cluster has no name.");
                        ui::hint(&Hint::Next("ployz cluster name <name>".into()));
                    }
                })
                .map_err(Into::into)
            }
        }
    })
}

fn through_cloud(
    runtime: &tokio::runtime::Runtime,
    root: &ArgMatches,
    credential: &Credential,
    name: &ClusterName,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let key = uuid::Uuid::new_v4().to_string();
    let input = json!({ "name": name.as_str() });
    let retry = crate::cli::Rerun::again(root);
    let ran = crate::yes::answered(leaf_matches(root), &retry, |approval| {
        runtime.block_on(published::run_on(
            credential,
            "cluster_rename",
            input.clone(),
            Carried {
                key: Some(&key),
                approval,
            },
        ))
    })
    .map_err(Error::from)?;
    let named = Named {
        cluster: ClusterNamed {
            name: Some(name.clone()),
        },
    };
    let sentence = ran.message.unwrap_or_else(|| saved(name.as_str()));
    out.done(&named, sentence).map_err(Into::into)
}

fn saved(name: &str) -> String {
    format!("Saved {name} as the Cluster's name. It applies when a Server is online.")
}
