//! `ployz registry`: the logins this Cluster's Servers pull private images with, one per
//! registry. The CLI seals a login to the Cluster before it leaves this computer.

use std::io::Read;

use clap::{ArgMatches, Command};
use ployz_core::{RegistryAuth, RpcErrorCode, cluster_sealing_key};
use serde_json::json;

use super::{Error, leaf_matches, with_client};
use crate::cli::{Rerun, base, positional, switch, value};
use crate::cluster::registry;
use crate::ui::{self, Table};

/// The most a registry token holds on stdin. The longest common ones run about 2 KiB.
const TOKEN_LIMIT: usize = 4096;

pub(crate) fn group(command: Command) -> Command {
    command.about("Save the logins your Servers pull private images with")
}

pub(crate) fn login_command(command: Command) -> Command {
    base(
        command,
        "Save a login every Server uses to pull private images",
    )
    .long_about(
        "Save a login for one registry. Every Server pulls that registry's images with it, \
         including Servers you add later. The token is sealed to the Cluster on this \
         computer, and Ployz never shows it again. Saving again replaces the login.",
    )
    .after_help(concat!(
        "Examples:\n",
        "  ployz registry login ghcr.io --username octo\n",
        "  ployz registry login ghcr.io --username octo --password-stdin < token.txt\n",
        "  ployz registry login registry.acme.com --username octo --not-on-ployz"
    ))
    .arg(positional("registry", true).help("The registry's host, such as ghcr.io or docker.io"))
    .arg(
        value("username", Some('u'))
            .required(true)
            .help("Your username at the registry"),
    )
    .arg(
        switch("password-stdin", None)
            .help("Read the token or password from stdin instead of asking for it"),
    )
    .arg(
        switch("not-on-ployz", None)
            .help("Say that the registry and its sign-in don't run on Ployz"),
    )
}

pub(crate) fn ls_command(command: Command) -> Command {
    base(command, "List the registries with a saved login")
        .long_about("List the registries with a saved login. Usernames and tokens stay sealed.")
        .after_help(concat!(
            "Examples:\n",
            "  ployz registry ls\n",
            "  ployz registry ls --json"
        ))
}

pub(crate) fn logout_command(command: Command) -> Command {
    base(command, "Stop using the login saved for a registry")
        .long_about(
            "Stop using the login saved for a registry. Services keep running, but a Server \
             that doesn't hold a private image can't pull it any more. Your Servers still \
             store the old login, sealed, so revoke the token at the registry too.",
        )
        .after_help(concat!("Examples:\n", "  ployz registry logout ghcr.io"))
        .arg(positional("registry", true).help("The registry's host, such as ghcr.io"))
}

pub(crate) fn login(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let host = named_host(leaf)?;
    let username = (leaf.get_one::<String>("username"))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::usage("--username is empty."))?;
    let mut not_on_ployz = leaf.get_flag("not-on-ployz");
    if !not_on_ployz && !ployz_core::is_hosted_registry(&host) {
        ask_where_it_runs(root, &host)?;
        not_on_ployz = true;
    }
    let password = if leaf.get_flag("password-stdin") {
        read_token(std::io::stdin())?
    } else {
        ask_token(&host)?
    };
    let auth = RegistryAuth {
        username: Some(username),
        password,
    };
    let config = super::config_path(root)?;
    with_client(root, |client| {
        Box::pin(async move {
            let seal_to = super::device::seal_to(&config, client).await?;
            let machines = client.machines().await?;
            let claimed = cluster_sealing_key(machines.iter().map(|row| &row.machine));
            let seal_for = seal_to.key(client, claimed).await?;
            let saved = registry::save(client, &seal_for, &host, &auth, not_on_ployz).await?;
            let sentence = format!(
                "Saved the login for {}. Every Server pulls its images with it.",
                saved.host
            );
            Ok(out.done(&json!({ "registry": saved }), sentence)?)
        })
    })
}

pub(crate) fn ls(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    with_client(root, |client| {
        Box::pin(async move {
            let kept = registry::list(client).await?;
            let mut table = Table::new(["REGISTRY"], "No registry login is saved.");
            for host in &kept.hosts {
                table.row([host.clone()]);
            }
            let rows: Vec<_> = (kept.hosts.iter())
                .map(|host| json!({ "host": host }))
                .collect();
            Ok(out.list(&json!({ "registries": rows }), &table)?)
        })
    })
}

pub(crate) fn logout(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let host = named_host(leaf_matches(root))?;
    with_client(root, |client| {
        Box::pin(async move {
            let removed = registry::remove(client, host).await?;
            let sentence = if removed.changed {
                format!(
                    "Stopped using the login for {}. Revoke its token at the registry too.",
                    removed.host
                )
            } else {
                format!("No login is saved for {}.", removed.host)
            };
            Ok(out.done(&json!({ "registry": removed }), sentence)?)
        })
    })
}

fn named_host(leaf: &ArgMatches) -> Result<String, Error> {
    let typed = (leaf.get_one::<String>("registry")).map_or("", String::as_str);
    registry::host(typed)
}

/// Go on once the person says that registry `host` runs outside Ployz.
fn ask_where_it_runs(root: &ArgMatches, host: &str) -> Result<(), Error> {
    if ui::unasked().is_none() {
        ui::note("Ployz Cloud could read a login for a registry that runs on Ployz.");
    }
    ui::confirm(
        &format!("Do {host} and its sign-in both run somewhere else?"),
        |why| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!(
                    "Ployz Cloud could read a login for a registry that runs on Ployz, and {why}. \
                     If {host} and its sign-in both run somewhere else, add --not-on-ployz."
                ),
            )
            .hint(Rerun::again(root).switch("not-on-ployz"))
        },
        "No login was saved.",
    )
}

fn read_token(stdin: impl Read) -> Result<String, Error> {
    let bytes = super::read_bounded(stdin, TOKEN_LIMIT)
        .map_err(|error| {
            Error::caused(
                RpcErrorCode::InvalidArgument,
                "Could not read the token from stdin",
                error,
            )
        })?
        .ok_or_else(|| {
            Error::usage(format!(
                "The token on stdin is over {}. Use a shorter one.",
                ployz_core::Bytes(TOKEN_LIMIT as u64).exact()
            ))
        })?;
    let token =
        String::from_utf8(bytes).map_err(|_| Error::usage("The token on stdin isn't UTF-8."))?;
    let token = token.trim_end_matches(['\r', '\n']);
    if token.is_empty() {
        return Err(Error::usage(
            "stdin holds no token. Create one at the registry that can read your images.",
        ));
    }
    Ok(token.to_owned())
}

fn ask_token(host: &str) -> Result<String, Error> {
    let token = ui::secret(
        &format!("Token or password for {host}"),
        |why| {
            Error::secret_required(format!(
                "Ployz can't ask for the token, as {why}. Pipe it with --password-stdin."
            ))
        },
        "Cancelled. No login was saved.",
    )?;
    if token.is_empty() {
        return Err(Error::usage("The token is empty."));
    }
    if token.len() > TOKEN_LIMIT {
        return Err(Error::usage("The token is too long. Use a shorter one."));
    }
    Ok(token)
}
