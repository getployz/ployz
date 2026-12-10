use ployz_core::SealingPublicKey;
use ployz_core::authority::{KeyChange, KeyRef, KeyStep, Signed};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::Error;
use super::super::key::members::Bundle;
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

pub(super) async fn remove(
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
        .map(|removal| (removal.user_id.clone(), removal.keys.clone()))
        .collect::<Vec<_>>();
    for (user_id, keys) in signable {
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
