//! The Device step of `ployz login`: this computer's Device, trusted on every Server that
//! doesn't trust it yet by a person's passkey on the sign-in page. Cloud only carries the
//! request and the passkey's answer; each Server checks the passkey and the Device it names.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ployz_core::authority::{AuthorityRefusal, KeyChange, KeyMember, KeyStep, NewKey, Signed};
use ployz_core::{CheckCode, DeviceKey, RpcError, RpcErrorCode, SealingPublicKey};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::{Error, route};
use super::members::{Bundle, Roster, Survey};
use super::{Answer, answered, results};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::SignedIn;
use crate::device::key;
use crate::ui::{self, Gaps, Tone};

/// How long `ployz login` waits for a passkey on the sign-in page.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
const POLL: Duration = Duration::from_secs(2);

/// The sign-in page that approves the Device `key`, with `user_code` when it signs the
/// terminal in first.
pub(in crate::handlers) fn page(sign_in: &str, key: DeviceKey) -> String {
    let separator = if sign_in.contains('?') { '&' } else { '?' };
    format!("{sign_in}{separator}device={}", key.code())
}

pub(in crate::handlers) enum LoginKey {
    Own(DeviceKey),
    Pending {
        secret: [u8; 32],
        own: PathBuf,
        request: PathBuf,
    },
}

impl LoginKey {
    pub(in crate::handlers) fn read(config: &Path) -> Result<Self, Error> {
        let own = key::path(config);
        let request = key::request_path(config);
        loop {
            if let Some(secret) = key::load(&own)? {
                return Ok(Self::Own(key::public(&secret)));
            }
            key::store(&request, &key::generate())?;
            let secret = match key::load(&request) {
                Ok(Some(secret)) => secret,
                Ok(None) => continue,
                Err(key::KeyError::Read { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if key::load(&own)?.is_some() {
                continue;
            }
            return Ok(Self::Pending {
                secret,
                own,
                request,
            });
        }
    }

    pub(in crate::handlers) fn public(&self) -> DeviceKey {
        match self {
            Self::Own(key) => *key,
            Self::Pending { secret, .. } => key::public(secret),
        }
    }

    pub(in crate::handlers) fn keep(&self) -> Result<(), Error> {
        let Self::Pending {
            secret,
            own,
            request,
        } = self
        else {
            return Ok(());
        };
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
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<Refusal>,
    #[serde(flatten)]
    gaps: Gaps,
}

/// The Servers that refused the approval because they don't trust the passkey that gave
/// it, and what trusts this computer instead.
#[derive(Serialize)]
pub(in crate::handlers) struct Refusal {
    servers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passkey: Option<String>,
    next: Vec<Next>,
}

#[derive(Serialize)]
#[serde(tag = "on", rename_all = "snake_case")]
enum Next {
    TrustedDevice {
        #[serde(skip_serializing_if = "Option::is_none")]
        device: Option<String>,
        run: String,
    },
    EachServer {
        servers: Vec<String>,
        run: String,
    },
    ThisComputer {
        run: String,
    },
}

impl Refusal {
    fn say(&self) {
        ui::warn(self.warning());
        for line in self.next_lines() {
            ui::note(format_args!("  {} {line}", Tone::Label.paint("next:")));
        }
    }

    fn warning(&self) -> String {
        let they = if self.servers.len() == 1 {
            "it doesn't"
        } else {
            "they don't"
        };
        let passkey = self.passkey.as_ref().map_or_else(
            || "the passkey you used".to_owned(),
            |code| format!("passkey {code}"),
        );
        format!(
            "{} refused this computer: {they} trust {passkey}.",
            self.servers.join(", ")
        )
    }

    fn next_lines(&self) -> Vec<String> {
        self.next
            .iter()
            .enumerate()
            .map(|(index, next)| {
                let or = if index == 0 { "" } else { "or " };
                match next {
                    Next::TrustedDevice {
                        device: Some(device),
                        run,
                    } => format!("{or}trust it from device {device}: {run}"),
                    Next::TrustedDevice { device: None, run } => {
                        format!("{or}trust it from a device your servers trust: {run}")
                    }
                    Next::EachServer { servers, run } => {
                        format!("{or}on {}: {run}", servers.join(", "))
                    }
                    Next::ThisComputer { run } => {
                        format!("{or}run {run} and approve with a passkey your servers trust")
                    }
                }
            })
            .collect()
    }
}

impl DeviceStep {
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
        if let Some(refusal) = &self.refusal {
            refusal.say();
        }
        self.gaps
            .warn_that("it may not trust this computer yet; run ployz login again once it's back");
        if self.refusal.is_some() {
            return Err(crate::handlers::Failure::partial());
        }
        self.gaps.outcome()
    }
}

/// File this computer's Device `login` key with Cloud for the Servers that don't trust it
/// yet, then, unless every Server already does or `wait` is false, wait for a passkey's
/// approval on the sign-in page and hand it to each of them. `shown` says the page link was
/// already printed with the sign-in.
///
/// # Errors
/// Refuses when the Servers can't be read, Cloud refuses the request, the approval names
/// another Device, or no approval comes in time.
pub(in crate::handlers) async fn trust_this_device(
    leaf: &clap::ArgMatches,
    signed_in: &SignedIn,
    login: &LoginKey,
    shown: bool,
    wait: bool,
    out: &ui::Follow,
) -> Result<DeviceStep, Error> {
    let key = login.public();
    let code = key.check_code();
    let credential = &Credential::Device(signed_in.clone());
    let url = format!(
        "{}&organization={}",
        page(&format!("{}/device", signed_in.cloud), key),
        signed_in.organization.slug
    );
    let step = |status, servers, gaps| DeviceStep {
        code,
        status,
        url: None,
        servers,
        refusal: None,
        gaps,
    };
    let client = match route::connect_or_none(leaf, None).await {
        Ok(client) => client,
        Err(error) if error.report().code == RpcErrorCode::from(ployz_core::FORBIDDEN_CODE) => {
            ui::note(format_args!(
                "{} This computer isn't approved on your servers.",
                error.report().message
            ));
            return Ok(step("skipped", Vec::new(), Gaps::default()));
        }
        Err(error) if error.report().code == RpcErrorCode::Unavailable => {
            ui::note(format_args!(
                "{} This computer isn't approved on your servers yet; run ployz login again once one is back.",
                error.report().message
            ));
            return Ok(step("unreachable", Vec::new(), Gaps::default()));
        }
        Err(error) => return Err(error),
    };
    let Some(mut client) = client else {
        file(credential, key, None).await?;
        login.keep()?;
        return Ok(step("no_servers", Vec::new(), Gaps::default()));
    };
    let mut roster = match Roster::survey(&mut client).await? {
        Survey::Ready(roster) => *roster,
        Survey::Outdated(outdated) => {
            ui::warn(format!(
                "{} need an upgrade before this computer can be approved on them. Run {}, then {}.",
                outdated.names(),
                outdated.upgrade(leaf),
                crate::cli::rerun(leaf, &["login"])
            ));
            return Ok(step("outdated", Vec::new(), Gaps::default()));
        }
    };
    let mut missing: Vec<KeyMember> = roster
        .members
        .iter()
        .filter(|member| !member.trusted.devices().any(|held| held == key))
        .map(|member| member.key)
        .collect();
    missing.sort_by_key(|member| member.id);
    let cluster = roster.cluster()?;
    file(credential, key, Some((cluster, &missing))).await?;
    let some_server_trusts = missing.len() < roster.members.len();
    if some_server_trusts {
        login.keep()?;
    }
    let unread = std::mem::take(&mut roster.gaps);
    if missing.is_empty() {
        let status = if unread.is_complete() {
            "trusted"
        } else {
            "partial"
        };
        return Ok(step(status, Vec::new(), unread));
    }
    if !wait {
        return Ok(DeviceStep {
            url: Some(url),
            ..step("pending", Vec::new(), unread)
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
    ui::note_inline(format_args!(
        "Check the page shows device {code}. Waiting for approval... "
    ));
    let approval = approval(credential, key, cluster, &missing).await?;
    let (answers, sent) = Bundle::of(vec![approval])
        .send(&client, &roster.reach)
        .await;
    let (distrusting, failures): (Vec<_>, Vec<_>) = sent
        .failures
        .into_iter()
        .partition(|failure| distrusts_passkey(&failure.error));
    let gaps = roster.reach.named(Gaps::from_parts(
        unread.failures.into_iter().chain(failures).collect(),
        unread.omitted.into_iter().chain(sent.omitted).collect(),
    ));
    let refusal = if distrusting.is_empty() {
        None
    } else {
        let servers = distrusting
            .iter()
            .map(|failure| roster.reach.name(&failure.machine_id))
            .collect();
        Some(report_refusal(credential, key, servers, &roster.members, leaf).await)
    };
    let status = match (&refusal, answers.is_empty()) {
        (Some(_), true) => "refused",
        (None, _) if gaps.is_complete() => "approved",
        _ => "partial",
    };
    if !ui::json() {
        ui::note(match status {
            "refused" => "refused.",
            "approved" => "approved.",
            _ => "partly approved.",
        });
    }
    let some_server_trusted = !answers.is_empty();
    if some_server_trusted {
        login.keep()?;
    }
    Ok(DeviceStep {
        refusal,
        ..step(status, answered(&roster.reach, answers), gaps)
    })
}

/// Whether a Server refused the approval because it doesn't trust the passkey that gave it.
fn distrusts_passkey(error: &RpcError) -> bool {
    error.code.as_str() == ployz_core::FORBIDDEN_CODE
        && error
            .message
            .ends_with(&AuthorityRefusal::UnknownPasskey.to_string())
}

/// Tell Cloud the Servers refused its approval, so the next `ployz login` waits for a new
/// one, and learn the passkey it was and how to trust it.
async fn report_refusal(
    credential: &Credential,
    key: DeviceKey,
    servers: Vec<String>,
    members: &[super::members::Member],
    leaf: &clap::ArgMatches,
) -> Refusal {
    let mut devices: Option<Vec<String>> = None;
    for member in members {
        let held: Vec<String> = member
            .trusted
            .devices()
            .map(|device| device.code().to_string())
            .collect();
        devices = Some(match devices {
            None => held,
            Some(kept) => kept
                .into_iter()
                .filter(|code| held.contains(code))
                .collect(),
        });
    }
    let body = json!({ "key": key.to_string(), "servers": servers, "devices": devices.unwrap_or_default() });
    let path = format!("device-requests/{}/refusal", key.code());
    let cloud: Refused = match cloud::account::call(credential, Method::POST, &path, Some(&body))
        .await
    {
        Ok(cloud) => cloud,
        Err(error) => {
            ui::warn(format!(
                "Ployz Cloud didn't take the refusal ({error}); the next ployz login may hand it out again."
            ));
            Refused::default()
        }
    };
    let mut next = Vec::new();
    if let Some(passkey) = &cloud.passkey {
        next.push(Next::TrustedDevice {
            device: cloud.approve_from,
            run: format!("ployz device approve {}", passkey.check_code),
        });
        next.push(Next::EachServer {
            servers: servers.clone(),
            run: format!("sudo ployz key add {}", passkey.install_line),
        });
    }
    next.push(Next::ThisComputer {
        run: crate::cli::rerun(leaf, &["login"]),
    });
    Refusal {
        servers,
        passkey: cloud.passkey.map(|passkey| passkey.check_code),
        next,
    }
}

#[derive(Default, Deserialize)]
struct Refused {
    passkey: Option<RefusedPasskey>,
    approve_from: Option<String>,
}

#[derive(Deserialize)]
struct RefusedPasskey {
    check_code: String,
    install_line: String,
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
