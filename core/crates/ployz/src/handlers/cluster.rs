use clap::{ArgMatches, Command};
use ployz_core::{ClusterName, ClusterNamed, Hint};
use serde::Serialize;

use super::{Error, leaf_matches, route, runtime};
use crate::cli::{base, positional};
use crate::cluster::name::{parse, read, set};
use crate::ui;

pub(crate) fn group(command: Command) -> Command {
    command.about("Show the Cluster, and change its name, web traffic or Private Access")
}

pub(crate) fn name_command(command: Command) -> Command {
    base(command, "Show or set the Cluster's name")
        .long_about("Show or set the Cluster's name. A rename changes every Service's long private address, such as db.prod.acme.ployz.internal.")
        .after_help(concat!(
            "Examples:\n",
            "  ployz cluster name\n",
            "  ployz cluster name acme"
        ))
        .arg(positional("name", false).help("The new name, such as acme"))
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
    runtime()?.block_on(async {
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
