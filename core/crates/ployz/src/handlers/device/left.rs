use clap::ArgMatches;
use ployz_core::authority::{KeyChange, KeyRef, KeyStep, Signed};
use ployz_core::{DeviceKey, RpcErrorCode, SealingPublicKey};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::key::members::Bundle;
use super::super::{Error, config_path, leaf_matches};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::LoginError;
use crate::device::DeviceSigning;
use crate::ui;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Removals {
    cluster: Option<SealingPublicKey>,
    removals: Vec<Removal>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Removal {
    user_id: String,
    name: String,
    email: String,
    signed: bool,
    needs_signature: bool,
    keys: Vec<KeyRef>,
    waiting: Vec<String>,
    refused: Vec<Refused>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Refused {
    server: String,
    reason: String,
}

impl Removal {
    fn line(&self) -> String {
        let who = &self.email;
        if let Some(refused) = self.refused.first() {
            return format!("{who}: {} refused: {}", refused.server, refused.reason);
        }
        if self.needs_signature {
            return format!("{who} left, and their keys are still trusted: ployz device rm --left");
        }
        format!("{who}'s keys: waiting on {}", self.waiting.join(", "))
    }
}

async fn read(
    credential: &Credential,
    organization: &str,
    keys: bool,
    sign: Option<(&str, Vec<Signed<KeyStep>>)>,
) -> Result<Removals, LoginError> {
    let body = match sign {
        Some((user_id, steps)) => json!({
            "organizationId": organization,
            "sign": { "userId": user_id, "steps": steps },
        }),
        None => json!({ "organizationId": organization, "keys": keys }),
    };
    cloud::account::call(credential, Method::POST, "key-removals", Some(&body)).await
}

pub(super) async fn under_way(credential: &Credential) -> Option<Removals> {
    let organization = cloud::account::acting_in(credential).await.ok()?;
    read(credential, &organization.id, false, None).await.ok()
}

pub(super) fn show(removals: &Removals) {
    for removal in &removals.removals {
        ui::note(removal.line());
    }
}

/// One line per key in `signable`, named as `device ls` names it.
fn key_lines<'a>(
    signable: impl IntoIterator<Item = (&'a str, &'a [KeyRef])>,
    own: DeviceKey,
) -> Vec<String> {
    let named = |key: &KeyRef| match key {
        KeyRef::Signing { key } if *key == own => {
            format!("device {} (this computer)", key.check_code())
        }
        KeyRef::Signing { key } => format!("device {}", key.code()),
        KeyRef::Passkey { key } => format!("passkey {}", key.check_code()),
        KeyRef::Client { .. } => format!("key {}", key.code()),
    };
    signable
        .into_iter()
        .flat_map(|(email, keys)| {
            keys.iter()
                .map(move |key| format!("{email}: {}", named(key)))
        })
        .collect()
}

/// Show every key about to be removed, and ask. Ployz Cloud says whose keys these are, so the
/// person reads them before this computer signs.
fn confirm(root: &ArgMatches, signable: &[Signable], own: DeviceKey) -> Result<(), Error> {
    let lines = key_lines(
        signable
            .iter()
            .map(|left| (left.email.as_str(), left.keys.as_slice())),
        own,
    );
    for line in &lines {
        ui::note(line);
    }
    let leaf = leaf_matches(root);
    if signable
        .iter()
        .any(|left| left.keys.contains(&KeyRef::Signing { key: own }))
    {
        super::warn_own(&crate::device::key::path(&config_path(leaf)?));
    }
    if leaf.get_flag("yes") {
        return Ok(());
    }
    let what = match lines.len() {
        1 => "this key".to_owned(),
        count => format!("these {count} keys"),
    };
    ui::confirm(
        &format!("Remove {what} from every server?"),
        |why| {
            Error::detailed(
                RpcErrorCode::ConfirmationRequired,
                format!("Removing {what} needs your yes, and {why}. Nothing removed."),
                json!({ "keys": lines }),
            )
            .hint(crate::cli::Rerun::again(root).switch("yes"))
        },
        "Nothing removed.",
    )
}

struct Signable {
    user_id: String,
    email: String,
    keys: Vec<KeyRef>,
}

pub(super) async fn remove(
    root: &ArgMatches,
    credential: &Credential,
    signing: &DeviceSigning,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let organization = cloud::account::acting_in(credential).await?;
    let mut removals = read(credential, &organization.id, true, None).await?;
    let Some(cluster) = removals.cluster else {
        return out
            .done(&removals, "Nobody who left has keys on your servers.")
            .map_err(Into::into);
    };
    let signable = removals
        .removals
        .iter()
        .filter(|removal| !removal.keys.is_empty())
        .map(|removal| Signable {
            user_id: removal.user_id.clone(),
            email: removal.email.clone(),
            keys: removal.keys.clone(),
        })
        .collect::<Vec<_>>();
    if !signable.is_empty() {
        confirm(root, &signable, signing.device_key())?;
    }
    for Signable { user_id, keys, .. } in signable {
        let changes = keys
            .into_iter()
            .map(|key| KeyChange::Remove { key })
            .collect();
        let steps = Bundle::sign(signing, cluster, changes)?.into_steps();
        removals = read(credential, &organization.id, true, Some((&user_id, steps))).await?;
    }
    if removals.removals.is_empty() {
        return out
            .done(
                &removals,
                "Removed the keys of everyone who left from every server.",
            )
            .map_err(Into::into);
    }
    let refused = removals
        .removals
        .iter()
        .any(|removal| !removal.refused.is_empty());
    let shown = out.reply(&removals, || show(&removals));
    if refused {
        return shown.map_err(Error::from).and(Err(Error::partial()));
    }
    shown.map_err(Into::into)
}
