//! Your own passkeys, as Ployz Cloud filed them, and the one Key step this computer's
//! Device signs to trust them on every Server. Cloud names the keys and says which one
//! Server lists, which only decides what to offer: a Server trusts a passkey only from a
//! Device's signed step, and only once the person chose it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::ArgMatches;
use ployz_core::authority::{KeyChange, NewKey, Passkey};
use ployz_core::first_key::LineKey;
use ployz_core::{
    CheckCode, DeviceCode, DeviceSet, InspectRequest, KeyStepRequest, RpcErrorCode, op,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::key::members::{Bundle, Member, Roster};
use super::super::{Error, config_path, leaf_matches, runtime};
use super::{Answer, Outcome, Settled};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::{CredentialStore, LoginError};
use crate::cluster::Call;
use crate::connect::Client;
use crate::device::{DeviceSigning, key};
use crate::ui;

/// `server add`'s flags for the passkeys a new Cluster trusts.
pub(crate) const TRUST_FLAG: &str = "trust-passkey";
pub(crate) const SKIP_FLAG: &str = "no-passkeys";

/// How often a command looks for passkeys of yours that your Servers don't trust yet.
const NUDGE_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a command's look may hold up its exit.
const NUDGE_WITHIN: Duration = Duration::from_secs(3);

/// One passkey of yours, as Cloud filed it.
#[derive(Clone, Debug)]
pub(crate) struct Yours {
    pub(crate) passkey: Passkey,
    /// When you added it, as Cloud recorded it.
    pub(crate) added: String,
    /// Whether the first Server Cloud reached trusts it; `None` when none answered.
    trusted: Option<bool>,
}

impl Yours {
    pub(crate) fn check_code(&self) -> CheckCode {
        self.passkey.public_key.check_code()
    }

    fn described(&self) -> String {
        format!(
            "{}  {}, added {}",
            self.check_code(),
            self.passkey.account,
            shown_time(&self.added)
        )
    }
}

/// Your passkeys, and whether this computer's Device is one your Servers trust.
pub(crate) struct Account {
    pub(crate) passkeys: Vec<Yours>,
    device_trusted: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    passkeys: Vec<Filed>,
    device_trusted: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filed {
    line: String,
    created_at: String,
    trusted: Option<bool>,
}

/// Your passkeys in `organization`, with this computer's `device` named so Cloud says
/// whether your Servers trust it. A Cloud from before this list has none to give.
///
/// # Errors
/// Returns Cloud's failure.
pub(crate) async fn yours(
    credential: &Credential,
    organization: &str,
    device: Option<DeviceCode>,
) -> Result<Account, LoginError> {
    let body = match device {
        Some(device) => json!({ "organizationId": organization, "device": device.to_string() }),
        None => json!({ "organizationId": organization }),
    };
    let listed: Listed =
        match cloud::account::call(credential, Method::POST, "passkeys", Some(&body)).await {
            Err(LoginError::Status { status: 404, body })
                if cloud::account::refusal(body.as_bytes()).is_none() =>
            {
                return Ok(Account {
                    passkeys: Vec::new(),
                    device_trusted: None,
                });
            }
            listed => listed?,
        };
    Ok(Account {
        passkeys: listed
            .passkeys
            .into_iter()
            .filter_map(|filed| match LineKey::parse(&filed.line) {
                Ok(LineKey::Passkey { passkey }) => Some(Yours {
                    passkey,
                    added: filed.created_at,
                    trusted: filed.trusted,
                }),
                Ok(LineKey::Device { .. }) | Err(_) => None,
            })
            .collect(),
        device_trusted: listed.device_trusted,
    })
}

/// The passkey of yours whose full code is `code`, if one is.
///
/// # Errors
/// Returns Cloud's failure.
pub(super) async fn named(
    credential: &Credential,
    code: CheckCode,
) -> Result<Option<Yours>, LoginError> {
    let organization = cloud::account::acting_in(credential).await?;
    Ok(yours(credential, &organization.id, None)
        .await?
        .passkeys
        .into_iter()
        .find(|yours| yours.check_code() == code))
}

/// The passkeys a Cluster this `server add` founds will trust: the ones `--trust-passkey`
/// names, none with `--no-passkeys`, else every one once the person says yes. A run that
/// can't ask stops before anything is enrolled, naming each passkey and both flags, so
/// an agent chooses rather than skipping them unseen.
///
/// # Errors
/// Refuses a named code that isn't one of yours, and a run that can't ask when neither
/// flag chose.
pub(crate) fn chosen(root: &ArgMatches, yours: &[Yours]) -> Result<Vec<Passkey>, Error> {
    let leaf = leaf_matches(root);
    if leaf.get_flag(SKIP_FLAG) {
        return Ok(Vec::new());
    }
    let named = leaf
        .get_many::<String>(TRUST_FLAG)
        .into_iter()
        .flatten()
        .map(|typed| CheckCode::parse(typed))
        .collect::<Result<Vec<_>, _>>()?;
    if !named.is_empty() {
        return named
            .into_iter()
            .map(|code| {
                yours
                    .iter()
                    .find(|yours| yours.check_code() == code)
                    .map(|yours| yours.passkey.clone())
                    .ok_or_else(|| not_yours(code, yours))
            })
            .collect();
    }
    if yours.is_empty() {
        return Ok(Vec::new());
    }
    if ui::json() || !ui::can_prompt() {
        return Err(unchosen(root, yours));
    }
    ui::note("Your passkeys:");
    for passkey in yours {
        ui::note(format_args!("  {}", passkey.described()));
    }
    let trust = ui::agree("Trust them on the new Cluster too?", |_| {
        unchosen(root, yours)
    })?;
    Ok(if trust {
        yours.iter().map(|yours| yours.passkey.clone()).collect()
    } else {
        Vec::new()
    })
}

/// What a person sees of one passkey before choosing it.
#[derive(Serialize)]
struct Offered {
    check_code: String,
    account: String,
    added: String,
}

fn offered(yours: &[Yours]) -> Vec<Offered> {
    yours
        .iter()
        .map(|yours| Offered {
            check_code: yours.check_code().to_string(),
            account: yours.passkey.account.to_string(),
            added: yours.added.clone(),
        })
        .collect()
}

fn unchosen(root: &ArgMatches, yours: &[Yours]) -> Error {
    let listed: Vec<String> = yours
        .iter()
        .map(|passkey| format!("  {}", passkey.described()))
        .collect();
    let first = yours.first().map(Yours::check_code);
    let mut error = Error::detailed(
        RpcErrorCode::ConfirmationRequired,
        format!(
            "Choose whether the new Cluster trusts your passkeys. Add --{TRUST_FLAG} CODE for each one it should trust, or --{SKIP_FLAG}. Nothing was enrolled.\n{}",
            listed.join("\n")
        ),
        json!({
            "passkeys": offered(yours),
            "flags": [format!("--{TRUST_FLAG}"), format!("--{SKIP_FLAG}")],
        }),
    );
    if let Some(first) = first {
        error = error.hint(crate::cli::Rerun::again(root).set(TRUST_FLAG, &first.to_string()));
    }
    error
}

fn not_yours(code: CheckCode, yours: &[Yours]) -> Error {
    let listed: Vec<String> = yours
        .iter()
        .map(|passkey| format!("  {}", passkey.described()))
        .collect();
    Error::detailed(
        RpcErrorCode::NotFound,
        if listed.is_empty() {
            format!("{code} isn't one of your passkeys, and you have none. Nothing was enrolled.")
        } else {
            format!(
                "{code} isn't one of your passkeys. Nothing was enrolled. Yours:\n{}",
                listed.join("\n")
            )
        },
        json!({ "passkeys": offered(yours) }),
    )
}

/// Trust `passkeys` on the Server `client` just founded, signed by this computer's Device
/// as one bundle. Servers that join later take what it trusts.
///
/// # Errors
/// Fails when this computer has no Device key, the Server holds no Cluster key, or the
/// Server refuses the step.
pub(crate) async fn trust_founded(
    client: &Client,
    config: &Path,
    passkeys: &[Passkey],
) -> Result<(), Error> {
    let signing = DeviceSigning::load(&key::path(config))?
        .ok_or_else(|| Error::conflict("This computer has no device key to sign with."))?;
    let details = client
        .call_shared::<op::Inspect>(InspectRequest::default(), Call::once())
        .await
        .map_err(crate::connect::rpc_error)?;
    let member = Member::of(details);
    let cluster = member
        .cluster
        .ok_or_else(|| Error::conflict("The new Server holds no Cluster key yet."))?;
    let changes: Vec<KeyChange> = passkeys
        .iter()
        .filter(|passkey| !holds(&member, passkey))
        .map(|passkey| trust(passkey, vec![member.key]))
        .collect();
    if changes.is_empty() {
        return Ok(());
    }
    for step in Bundle::sign(&signing, cluster, changes)?.into_steps() {
        client
            .call_shared::<op::KeyStep>(KeyStepRequest { step }, Call::once())
            .await
            .map_err(crate::connect::rpc_error)?;
    }
    Ok(())
}

/// Trust `passkey` on every Server `client` reaches that doesn't yet, as one bundle this
/// computer's Device signs.
///
/// # Errors
/// Fails when the Servers can't be read or name no single Cluster key, or the bundle
/// can't be signed.
pub(super) async fn trust_everywhere(
    client: &mut Client,
    signing: &DeviceSigning,
    passkey: &Passkey,
) -> Result<Settled, Error> {
    let roster = Roster::read(client).await?;
    let cluster = roster.cluster()?;
    let (held, lacking): (Vec<&Member>, Vec<&Member>) = roster
        .members
        .iter()
        .partition(|member| holds(member, passkey));
    let code = passkey.code();
    let mut answers: Vec<Answer> = held
        .iter()
        .map(|member| Answer {
            machine_id: member.key.id,
            server: member.name.clone(),
            outcome: Outcome::Set(DeviceSet::AlreadyApproved { code }),
        })
        .collect();
    let mut gaps = roster.gaps;
    if !lacking.is_empty() {
        let members = lacking.iter().map(|member| member.key).collect();
        let bundle = Bundle::sign(signing, cluster, vec![trust(passkey, members)])?;
        let (sent, missed) = bundle.send(client, &roster.reach).await;
        answers.extend(sent.into_iter().map(|(machine_id, set)| Answer {
            server: roster.reach.name(&machine_id),
            machine_id,
            outcome: Outcome::Set(set),
        }));
        gaps.extend(&missed.failures, &missed.omitted);
    }
    Ok(Settled { answers, gaps })
}

fn holds(member: &Member, passkey: &Passkey) -> bool {
    member
        .trusted
        .passkeys()
        .any(|held| held.passkey.code() == passkey.code())
}

fn trust(passkey: &Passkey, members: Vec<ployz_core::authority::KeyMember>) -> KeyChange {
    KeyChange::Trust {
        key: Box::new(NewKey::Passkey {
            passkey: passkey.clone(),
        }),
        members,
        prior: None,
    }
}

/// Say what approving passkey `yours` lets it do, and ask unless `--yes` said it.
pub(super) fn confirm(root: &ArgMatches, yours: &Yours) -> Result<(), Error> {
    let code = yours.check_code();
    ui::note(format!(
        "Passkey {code} ({}, added {}) can then approve server joins, deploy rules, Private Access and trash restores on every server.",
        yours.passkey.account,
        shown_time(&yours.added)
    ));
    if leaf_matches(root).get_flag("yes") {
        return Ok(());
    }
    ui::confirm(
        &format!("Approve passkey {code}?"),
        |why| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!("Approving passkey {code} needs your yes, and {why}. Nothing changed."),
            )
            .hint(crate::cli::Rerun::again(root).switch("yes"))
        },
        "Nothing approved.",
    )
}

/// The command that approves `code` on every Server, from a device they trust.
pub(crate) fn approve_command(code: CheckCode) -> String {
    format!("ployz device approve {code}")
}

/// A time Cloud recorded, as a person reads it.
fn shown_time(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map_or_else(
        |_| at.to_owned(),
        |at| {
            at.with_timezone(&chrono::Utc)
                .format("%-d %b %Y %H:%M UTC")
                .to_string()
        },
    )
}

/// What the nudge remembers beside the config: when it last looked, and the passkeys it
/// already named, so each is named once.
#[derive(Default, Deserialize, Serialize)]
struct Nudged {
    checked_at: i64,
    #[serde(default)]
    named: Vec<DeviceCode>,
}

fn nudged_path(config: &Path) -> PathBuf {
    config.with_file_name("passkeys-nudged.json")
}

/// After a command, at most hourly: on a computer signed in with a Device your Servers
/// trust, name once each passkey of yours they don't trust yet, with the command that
/// approves it. Silent on any failure, and under `--json`.
pub(crate) fn nudge(root: &ArgMatches) {
    if ui::json()
        || cloud::account::acts_with_token()
        || matches!(
            crate::cli::command_path(root).as_str(),
            "device approve" | "login" | "logout"
        )
    {
        return;
    }
    let Ok(config) = config_path(leaf_matches(root)) else {
        return;
    };
    let Ok(Some(own)) = key::load(&key::path(&config)) else {
        return;
    };
    let path = nudged_path(&config);
    let mut nudged: Nudged = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let every = i64::try_from(NUDGE_EVERY.as_secs()).unwrap_or(i64::MAX);
    if now.saturating_sub(nudged.checked_at) < every {
        return;
    }
    let Ok(runtime) = runtime() else {
        return;
    };
    let device = key::public(&own).code();
    let store = CredentialStore::beside(&config);
    let looked = runtime.block_on(async {
        tokio::time::timeout(NUDGE_WITHIN, async {
            let credential = cloud::account::from_env(&store).await.ok()?;
            let organization = cloud::account::acting_in(&credential).await.ok()?;
            yours(&credential, &organization.id, Some(device))
                .await
                .ok()
        })
        .await
    });
    let Ok(Some(account)) = looked else {
        return;
    };
    nudged.checked_at = now;
    if account.device_trusted == Some(true) {
        for passkey in account
            .passkeys
            .iter()
            .filter(|passkey| passkey.trusted == Some(false))
        {
            let code = passkey.passkey.code();
            if nudged.named.contains(&code) {
                continue;
            }
            ui::note(format_args!(
                "Your servers don't trust your passkey {} yet. Approve it on all of them: {}",
                code,
                approve_command(passkey.check_code())
            ));
            nudged.named.push(code);
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&nudged) {
        let _ = std::fs::write(&path, bytes);
    }
}

#[cfg(test)]
#[path = "passkey_tests.rs"]
mod tests;
