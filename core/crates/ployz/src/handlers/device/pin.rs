//! `ployz device pin`: keep the Cluster's Sealing public key as a Server reports it over
//! the local socket or SSH, so a later seal through Cloud can check the key Cloud sends.

use clap::{ArgMatches, Command};
use ployz_core::SealingPublicKey;
use serde::Serialize;

use super::super::{Error, config_path, leaf_matches, recovery, route, runtime};
use crate::cli::base;
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::Organization;
use crate::connect::Client;
use crate::sealing_pin::{Pin, Pins, SealTo, entry_pin};
use crate::ui::{self, Fields};
use ployz_core::Hint;

pub(crate) fn pin_command(command: Command) -> Command {
    base(command, "Pin the Cluster's Sealing Key on this computer")
        .long_about(
            "Reads the Sealing public key from a Server over SSH or its local socket, never \
             through Cloud, and keeps it for the Organization you're signed in to. \
             `ployz private-access on` and sealed variables then seal only to that key, and \
             refuse a different key from Ployz Cloud. Run it again if your Cluster's key \
             changes.",
        )
        .after_help(concat!(
            "Examples:\n",
            "  ployz device pin --connect ssh://root@203.0.113.10\n",
            "  sudo ployz device pin"
        ))
}

#[derive(Serialize)]
struct Pinned<'a> {
    organization: &'a str,
    server: String,
    public_key: SealingPublicKey,
    /// The key it replaced, when another was pinned.
    replaced: Option<SealingPublicKey>,
}

pub(crate) fn pin(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let runtime = runtime()?;
    let Some(credential) = route::signed_in(&runtime, matches)? else {
        return Err(Error::coded(
            ployz_core::RpcErrorCode::Unauthenticated,
            "Sign in first: the key is pinned for the Organization you're signed in to.",
        )
        .hint(Hint::Next("ployz login".to_owned())));
    };
    let config = config_path(matches)?;
    let pins = Pins::beside(&config);
    let (organization, pin, replaced) = runtime.block_on(async {
        let mut client = recovery::dial(matches, "ployz device pin").await?;
        pin_through(&mut client, &credential, &pins, &config).await
    })?;
    let pinned = Pinned {
        organization: &organization.slug,
        server: pin.server.to_string(),
        public_key: pin.public_key,
        replaced,
    };
    let mut record = Fields::new()
        .field("Organization", pinned.organization)
        .field("Server", &pinned.server)
        .field("Sealing Key", pinned.public_key.to_string());
    if let Some(old) = replaced {
        record = record.field("Replaced", old.to_string());
    }
    out.fields(&serde_json::json!({ "pin": pinned }), &record)
        .map_err(Into::into)
}

/// Pin the key `client`'s entry reports for the Organization `credential` acts in,
/// answering the other key it replaced, if any, and keep this computer's copy of that key,
/// which a computer that reaches its Servers only through Cloud can't make until it pins.
///
/// # Errors
///
/// Refuses a connection Cloud chose or carries, or plain TCP, and a Server whose key
/// isn't the one Cloud backs up for the Organization. Nothing is pinned then.
async fn pin_through(
    client: &mut Client,
    credential: &Credential,
    pins: &Pins,
    config: &std::path::Path,
) -> Result<(Organization, Pin, Option<SealingPublicKey>), Error> {
    if !SealTo::direct(client) {
        return Err(Error::usage(
            "ployz device pin reads the key over SSH or the local socket only. Run it on the \
             Server, or pass --connect ssh://user@host.",
        ));
    }
    let pin = entry_pin(client).await?;
    let organization = cloud::account::acting_in(credential).await?;
    if let Some(row) = recovery::recovery_row(credential, &organization.id).await?
        && row.public_key != pin.public_key
    {
        return Err(Error::conflict(format!(
            "Server {} holds a Sealing Key other than the one Ployz Cloud has for {}, so \
             nothing was pinned. Pin from a Server in this Organization.",
            pin.server, organization.slug
        ))
        .hint(Hint::Inspect("ployz ctx".to_owned())));
    }
    let replaced = pins
        .set(&organization.id, pin.clone())?
        .map(|old| old.public_key)
        .filter(|old| *old != pin.public_key);
    client.confirmed_sealing(Some(ployz_core::Sealing::Held {
        public_key: pin.public_key,
    }));
    crate::recovery_copy::offer(Some(credential), client, config).await;
    Ok((organization, pin, replaced))
}

pub(in crate::handlers) use crate::device::pin::{join_seal_to, seal_to};

#[cfg(test)]
#[path = "pin_tests.rs"]
mod tests;
