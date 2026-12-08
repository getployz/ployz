//! The keys of people who left the Organization, which Ployz Cloud holds until every
//! Server removed them. This computer's Device signs each removal; Cloud only hands it on,
//! and each Server checks the signature itself.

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
    fn signable(&self) -> bool {
        !self.keys.is_empty() && (!self.signed || !self.refused.is_empty())
    }

    fn line(&self) -> String {
        let who = &self.email;
        if let Some(refused) = self.refused.first() {
            return format!("{who}: {} refused: {}", refused.server, refused.reason);
        }
        if !self.signed {
            return format!("{who} left, and their keys are still trusted: ployz device rm --left");
        }
        format!("{who}'s keys: waiting on {}", self.waiting.join(", "))
    }
}

async fn read(
    credential: &Credential,
    organization: &str,
    sign: Option<(&str, Vec<Signed<KeyStep>>)>,
) -> Result<Removals, LoginError> {
    let body = match sign {
        Some((user_id, steps)) => json!({
            "organizationId": organization,
            "sign": { "userId": user_id, "steps": steps },
        }),
        None => json!({ "organizationId": organization }),
    };
    cloud::account::call(credential, Method::POST, "key-removals", Some(&body)).await
}

/// The removals still under way, for `ployz device ls` to show. `None` when Cloud can't say.
pub(super) async fn under_way(credential: &Credential) -> Option<Removals> {
    let organization = cloud::account::acting_in(credential).await.ok()?;
    read(credential, &organization.id, None).await.ok()
}

pub(super) fn show(removals: &Removals) {
    for removal in &removals.removals {
        ui::note(removal.line());
    }
}

/// Sign the removal of every key Cloud holds for people who left, with `signing`, and
/// hand each to Cloud, which delivers it to every Server.
///
/// # Errors
/// Returns Cloud's refusal or a signing failure.
pub(super) async fn remove(
    credential: &Credential,
    signing: &DeviceSigning,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    let organization = cloud::account::acting_in(credential).await?;
    let mut removals = read(credential, &organization.id, None).await?;
    let Some(cluster) = removals.cluster else {
        return out.done(&removals, "Nobody who left has keys on your servers.");
    };
    let signable = removals
        .removals
        .iter()
        .filter(|removal| removal.signable())
        .map(|removal| (removal.user_id.clone(), removal.keys.clone()))
        .collect::<Vec<_>>();
    for (user_id, keys) in signable {
        let changes = keys
            .into_iter()
            .map(|key| KeyChange::Remove { key })
            .collect();
        let steps = Bundle::sign(signing, cluster, changes)?.into_steps();
        removals = read(credential, &organization.id, Some((&user_id, steps))).await?;
    }
    if removals.removals.is_empty() {
        return out.done(
            &removals,
            "Removed the keys of everyone who left from every server.",
        );
    }
    let refused = removals
        .removals
        .iter()
        .any(|removal| !removal.refused.is_empty());
    let shown = out.reply(&removals, || show(&removals));
    if refused {
        return shown.and(Err(Error::partial()));
    }
    shown
}
