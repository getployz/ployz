//! The Device step of `ployz login`: this computer's Device, trusted on every Server that
//! doesn't trust it yet by a person's passkey on the sign-in page. Cloud only carries the
//! request and the passkey's answer; each Server checks the passkey and the Device it names.

use std::time::Duration;

use ployz_core::authority::{KeyChange, KeyMember, KeyStep, NewKey, Signed};
use ployz_core::{CheckCode, DeviceKey, SealingPublicKey};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::{Error, route};
use super::members::{Bundle, Roster};
use super::{Answer, answered, results};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::ui::{self, Gaps};

/// How long `ployz login` waits for a passkey on the sign-in page.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
const POLL: Duration = Duration::from_secs(2);

/// The sign-in page that approves the Device `key`, with `user_code` when it signs the
/// terminal in first.
pub(in crate::handlers) fn page(sign_in: &str, key: DeviceKey) -> String {
    let separator = if sign_in.contains('?') { '&' } else { '?' };
    format!("{sign_in}{separator}device={}", key.code())
}

/// What the Device step did.
#[derive(Serialize)]
pub(in crate::handlers) struct DeviceStep {
    code: CheckCode,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Answer>,
}

impl DeviceStep {
    /// Show what happened, at a terminal.
    pub(in crate::handlers) fn say(&self) {
        match self.status {
            "no_servers" => {}
            "trusted" => ui::stream(format_args!(
                "This computer's device {} is approved on your servers.",
                self.code
            )),
            "pending" => {}
            _ => ui::rows(&results(&self.servers)),
        }
    }
}

/// File this computer's Device `key` with Cloud for the Servers that don't trust it yet,
/// then, unless every Server already does or `wait` is false, wait for a passkey's approval
/// on the sign-in page and hand it to each of them. `shown` says the page link was already
/// printed with the sign-in.
///
/// # Errors
/// Refuses when the Servers can't be read, Cloud refuses the request, the approval names
/// another Device, or no approval comes in time.
pub(in crate::handlers) async fn trust_this_device(
    leaf: &clap::ArgMatches,
    credential: &Credential,
    key: DeviceKey,
    shown: bool,
    wait: bool,
) -> Result<DeviceStep, Error> {
    let code = key.check_code();
    let url = page(&format!("{}/device", credential.cloud()), key);
    let step = |status, servers| DeviceStep {
        code,
        status,
        url: None,
        servers,
    };
    let Some(mut client) = route::connect_or_none(leaf, None).await? else {
        file(credential, key, None).await?;
        return Ok(step("no_servers", Vec::new()));
    };
    let roster = Roster::read(&mut client).await?;
    let missing: Vec<KeyMember> = roster
        .members
        .iter()
        .filter(|member| !member.trusted.devices().any(|held| held == key))
        .map(|member| member.key)
        .collect();
    file(credential, key, Some((roster.cluster()?, &missing))).await?;
    if missing.is_empty() {
        return Ok(step("trusted", Vec::new()));
    }
    if !wait {
        return Ok(DeviceStep {
            url: Some(url),
            ..step("pending", Vec::new())
        });
    }
    if !shown {
        ui::note(format_args!(
            "Approve this computer with your passkey at {url}"
        ));
        if ui::interactive() {
            super::super::login::open_browser(&url);
        }
    }
    ui::event(
        "approval",
        json!({ "state": "waiting", "url": url, "device": code }),
    );
    ui::note(format_args!(
        "Check the page shows device {code}. Waiting for approval... "
    ));
    let approval = approval(credential, key).await?;
    let (answers, gaps) = Bundle::of(vec![approval])
        .send(&client, &roster.reach)
        .await;
    warn_missing(&roster, &gaps);
    Ok(step("approved", answered(&roster.reach, answers)))
}

/// Name the Servers that didn't answer, which still don't trust this computer.
fn warn_missing(roster: &Roster, gaps: &Gaps) {
    let missing: Vec<String> = [&roster.gaps, gaps]
        .into_iter()
        .flat_map(|gaps| {
            gaps.failures
                .iter()
                .map(|failure| failure.machine_id)
                .chain(gaps.omitted.iter().copied())
        })
        .map(|machine_id| roster.reach.name(&machine_id))
        .collect();
    if !missing.is_empty() {
        ui::warn(format!(
            "{} didn't answer and doesn't trust this computer yet. Run ployz login again once it's back.",
            missing.join(", ")
        ));
    }
}

async fn file(
    credential: &Credential,
    key: DeviceKey,
    terms: Option<(SealingPublicKey, &[KeyMember])>,
) -> Result<(), Error> {
    let body = match terms {
        Some((cluster, members)) => {
            json!({ "key": key.to_string(), "cluster": cluster, "members": members })
        }
        None => json!({ "key": key.to_string() }),
    };
    let filed: Filed =
        cloud::account::call(credential, Method::POST, "device-requests", Some(&body)).await?;
    if filed.code != key.code().to_string() {
        return Err(Error::conflict(format!(
            "Ployz Cloud filed this device as {} but its key hashes to {}. Nothing changed.",
            filed.code,
            key.code()
        )));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Filed {
    code: String,
}

#[derive(Deserialize)]
struct Pending {
    approval: Option<String>,
}

/// The passkey's approval of `key` once the sign-in page gives one. One naming any other
/// change is refused: Cloud carries it, so only what it names counts.
async fn approval(credential: &Credential, key: DeviceKey) -> Result<Signed<KeyStep>, Error> {
    let path = format!("device-requests/{}", key.code());
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let text = loop {
        let pending: Pending = cloud::account::call(credential, Method::GET, &path, None).await?;
        if let Some(text) = pending.approval {
            break text;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                Error::unavailable("No passkey approved this computer. Nothing changed.")
                    .hint(ployz_core::Hint::Next("ployz login".to_owned())),
            );
        }
        tokio::time::sleep(POLL).await;
    };
    let step: Signed<KeyStep> = serde_json::from_str(&text).map_err(|_| refused())?;
    match step.open().map(|body| body.change) {
        Ok(KeyChange::Trust { key: trusted, .. }) if *trusted == (NewKey::Device { key }) => {
            Ok(step)
        }
        _ => Err(refused()),
    }
}

fn refused() -> Error {
    Error::conflict("The approval Ployz Cloud returned isn't for this computer. Nothing changed.")
}
