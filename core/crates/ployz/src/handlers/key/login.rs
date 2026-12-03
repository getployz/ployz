//! The Device step of `ployz login`: this computer's Device, trusted on every Server that
//! doesn't trust it yet by a person's passkey on the sign-in page. Cloud only carries the
//! request and the passkey's answer; each Server checks the passkey and the Device it names.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ployz_core::authority::{KeyChange, KeyMember, KeyStep, NewKey, Signed};
use ployz_core::{CheckCode, DeviceKey, RpcErrorCode, SealingPublicKey};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::{Error, route};
use super::members::{Bundle, Roster};
use super::{Answer, answered, results};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::SignedIn;
use crate::device::key;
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

/// The Device key `ployz login` files: this computer's own, or until a Server trusts it, a
/// requested one kept apart, so nothing signs with a key no Server knows.
pub(in crate::handlers) enum LoginKey {
    Own(DeviceKey),
    Requested {
        secret: [u8; 32],
        own: PathBuf,
        request: PathBuf,
    },
}

impl LoginKey {
    /// This computer's Device key beside `config`, else its requested key, made now if it
    /// has none.
    ///
    /// # Errors
    /// Fails when a key can't be read or written.
    pub(in crate::handlers) fn read(config: &Path) -> Result<Self, Error> {
        let own = key::path(config);
        let request = key::request_path(config);
        if let Some(secret) = key::load(&own)? {
            return Ok(Self::Own(key::public(&secret)));
        }
        key::store(&request, &key::generate())?;
        let secret = key::load(&request)?.ok_or_else(|| key::KeyError::Write {
            path: request.clone(),
            source: std::io::ErrorKind::NotFound.into(),
        })?;
        // Another login may have kept its key while this one read the request.
        if let Some(secret) = key::load(&own)? {
            return Ok(Self::Own(key::public(&secret)));
        }
        Ok(Self::Requested {
            secret,
            own,
            request,
        })
    }

    pub(in crate::handlers) fn public(&self) -> DeviceKey {
        match self {
            Self::Own(key) => *key,
            Self::Requested { secret, .. } => key::public(secret),
        }
    }

    /// Make a requested key this computer's Device key once `step` says it may sign with it.
    /// A Device key already there is never replaced.
    ///
    /// # Errors
    /// Fails when a key can't be written or the request removed.
    pub(in crate::handlers) fn keep(&self, step: &DeviceStep) -> Result<(), Error> {
        let Self::Requested {
            secret,
            own,
            request,
        } = self
        else {
            return Ok(());
        };
        if !step.keeps_key() {
            return Ok(());
        }
        if !key::store(own, secret)? && key::load(own)?.as_ref() != Some(secret) {
            return Ok(());
        }
        match std::fs::remove_file(request) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(key::KeyError::Write {
                    path: request.clone(),
                    source: error,
                }
                .into())
            }
            _ => Ok(()),
        }
    }
}

/// What the Device step did, and the Servers it couldn't confirm.
#[derive(Serialize)]
pub(in crate::handlers) struct DeviceStep {
    code: CheckCode,
    status: &'static str,
    /// Whether some Server confirmed it trusts the key.
    #[serde(skip)]
    confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Answer>,
    #[serde(flatten)]
    gaps: Gaps,
}

impl DeviceStep {
    /// Whether this computer may sign with the key: a Server confirmed it trusts it, or
    /// there is no Server to refuse it.
    fn keeps_key(&self) -> bool {
        self.confirmed || self.status == "no_servers"
    }

    /// Show what happened, at a terminal.
    pub(in crate::handlers) fn say(&self) {
        match self.status {
            "trusted" => ui::stream(format_args!(
                "This computer's device {} is approved on your servers.",
                self.code
            )),
            "approved" | "partial" => ui::rows(&results(&self.servers)),
            _ => {}
        }
    }

    /// Name each Server that didn't confirm it trusts this computer, and fail as partial.
    ///
    /// # Errors
    /// Returns [`crate::Failure::partial`] when any Server didn't confirm.
    pub(in crate::handlers) fn outcome(&self) -> Result<(), Error> {
        self.gaps
            .warn_that("it may not trust this computer yet; run ployz login again once it's back");
        self.gaps.outcome()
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
    signed_in: &SignedIn,
    key: DeviceKey,
    shown: bool,
    wait: bool,
    out: &ui::Follow,
) -> Result<DeviceStep, Error> {
    let code = key.check_code();
    let credential = &Credential::Device(signed_in.clone());
    let url = format!(
        "{}&organization={}",
        page(&format!("{}/device", signed_in.cloud), key),
        signed_in.organization.slug
    );
    let step = |status, confirmed, servers, gaps| DeviceStep {
        code,
        status,
        confirmed,
        url: None,
        servers,
        gaps,
    };
    let client = match route::connect_or_none(leaf, None).await {
        Ok(client) => client,
        Err(error) if error.report().code == RpcErrorCode::from(ployz_core::FORBIDDEN_CODE) => {
            ui::note(format_args!(
                "{} This computer isn't approved on your servers.",
                error.report().message
            ));
            return Ok(step("skipped", false, Vec::new(), Gaps::default()));
        }
        Err(error) if error.report().code == RpcErrorCode::Unavailable => {
            ui::note(format_args!(
                "{} This computer isn't approved on your servers yet; run ployz login again once one is back.",
                error.report().message
            ));
            return Ok(step("unreachable", false, Vec::new(), Gaps::default()));
        }
        Err(error) => return Err(error),
    };
    let Some(mut client) = client else {
        file(credential, key, None).await?;
        return Ok(step("no_servers", false, Vec::new(), Gaps::default()));
    };
    let mut roster = Roster::read(&mut client).await?;
    let mut missing: Vec<KeyMember> = roster
        .members
        .iter()
        .filter(|member| !member.trusted.devices().any(|held| held == key))
        .map(|member| member.key)
        .collect();
    missing.sort_by_key(|member| member.id);
    let cluster = roster.cluster()?;
    file(credential, key, Some((cluster, &missing))).await?;
    let unread = std::mem::take(&mut roster.gaps);
    if missing.is_empty() {
        let status = if unread.is_complete() {
            "trusted"
        } else {
            "partial"
        };
        return Ok(step(status, !roster.members.is_empty(), Vec::new(), unread));
    }
    if !wait {
        return Ok(DeviceStep {
            url: Some(url),
            ..step("pending", false, Vec::new(), unread)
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
    out.event(
        "approval",
        json!({ "state": "waiting", "url": url, "device": code }),
    );
    ui::note(format_args!(
        "Check the page shows device {code}. Waiting for approval... "
    ));
    let approval = approval(credential, key, cluster, &missing).await?;
    let (answers, sent) = Bundle::of(vec![approval])
        .send(&client, &roster.reach)
        .await;
    let gaps = roster.reach.named(Gaps::from_parts(
        unread.failures.into_iter().chain(sent.failures).collect(),
        unread.omitted.into_iter().chain(sent.omitted).collect(),
    ));
    let status = if gaps.is_complete() {
        "approved"
    } else {
        "partial"
    };
    Ok(step(
        status,
        !answers.is_empty(),
        answered(&roster.reach, answers),
        gaps,
    ))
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

/// A filed request, with the passkey-answered Key step once the sign-in page gives one.
#[derive(Deserialize)]
struct Pending {
    key_step: Option<String>,
}

/// The passkey's approval of `key` on `cluster`'s `missing` Members, which this run read,
/// once the sign-in page gives one. One naming any other change or Servers is refused:
/// Cloud carries it, so only what it names counts.
async fn approval(
    credential: &Credential,
    key: DeviceKey,
    cluster: SealingPublicKey,
    missing: &[KeyMember],
) -> Result<Signed<KeyStep>, Error> {
    let path = format!("device-requests/{}", key.code());
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let text = loop {
        let pending: Pending = cloud::account::call(credential, Method::GET, &path, None).await?;
        if let Some(text) = pending.key_step {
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
    let Ok(body) = step.open() else {
        return Err(refused());
    };
    match body.change {
        KeyChange::Trust {
            key: trusted,
            mut members,
            ..
        } if *trusted == (NewKey::Device { key }) && body.cluster == cluster => {
            members.sort_by_key(|member| member.id);
            if members != missing {
                return Err(refused());
            }
            Ok(step)
        }
        KeyChange::Trust { .. } | KeyChange::Remove { .. } => Err(refused()),
    }
}

fn refused() -> Error {
    Error::conflict("The approval Ployz Cloud returned isn't for this computer. Nothing changed.")
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
