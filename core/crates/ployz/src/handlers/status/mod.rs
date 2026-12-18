//! `ployz status`: who you are, where commands act, and this host's Machine.

use std::time::Duration;

use clap::{ArgMatches, Command};
use serde::Serialize;
use serde_json::Value;

use super::link::scope;
use super::place::scoped;
use super::{Error, config_path, leaf_matches};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::{Account, CredentialStore, LoginError, Organization};
use crate::scope::Scope;
use crate::ui::{Fields, Next};

pub(super) fn command(command: Command) -> Command {
    scoped(crate::cli::base(
        command,
        "Show who you are, where commands act, and this host's Machine",
    ))
}

/// This host's Machine key and its fingerprint.
#[derive(Serialize)]
struct ThisMachine {
    wireguard_key: String,
    fingerprint: String,
}

/// Who commands act as.
#[derive(Serialize)]
struct Identity {
    /// `device` (a signed-in device) or `token` (`PLOYZ_KEY`).
    credential: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cloud: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<Account>,
    organization: Option<Organization>,
}

#[derive(Serialize)]
struct Status {
    #[serde(skip_serializing_if = "Option::is_none")]
    this_machine: Option<ThisMachine>,
    identity: Option<Identity>,
    scope: Scope,
    /// The Environment, what is staged in it, its Deployments and what needs attention
    /// there came from the Config Store: null and empty until the Servers keep them.
    environment: Option<Value>,
    staged: Option<Value>,
    deploying: Vec<Value>,
    attention: Vec<Value>,
}

/// `ployz status`: one call that orients an agent.
pub(super) fn status(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let config = config_path(matches)?;
    crate::context::Config::load_or_empty(&config)?;
    let runtime = super::runtime()?;
    let this_machine = this_machine(runtime.block_on(local_machine()).as_ref());
    let identity = runtime.block_on(identity(&config))?;
    let hint = identity.is_none().then(|| "ployz login".to_owned());
    let status = Status {
        this_machine,
        identity,
        scope: scope(matches)?,
        environment: None,
        staged: None,
        deploying: Vec::new(),
        attention: Vec::new(),
    };
    let followed = Next::new(&status, hint);
    let done = out.fields(&followed, &status_record(&status))?;
    followed.say();
    Ok(done)
}

/// Who this device acts as in Ployz Cloud, or `None` signed out.
async fn identity(config: &std::path::Path) -> Result<Option<Identity>, Error> {
    let credential = match cloud::account::from_env(&CredentialStore::beside(config)).await {
        Ok(credential) => credential,
        Err(LoginError::SignedOut) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(match &credential {
        Credential::Device(signed_in) => Identity {
            credential: "device",
            cloud: Some(signed_in.cloud.clone()),
            account: Some(signed_in.account.clone()),
            organization: Some(signed_in.organization.clone()),
        },
        Credential::Token { cloud, .. } => {
            let organizations = cloud::account::organizations(&credential).await?;
            Identity {
                credential: "token",
                cloud: Some(cloud.clone()),
                account: None,
                organization: organizations
                    .into_iter()
                    .find(|organization| organization.current)
                    .map(|organization| Organization {
                        id: organization.id,
                        slug: organization.slug,
                    }),
            }
        }
    }))
}

/// How long `status` waits for this host's daemon to say whether it still runs a Machine.
const LOCAL_INSPECT: Duration = Duration::from_secs(3);

/// This host's Machine, if its daemon answers on the local socket within [`LOCAL_INSPECT`].
async fn local_machine() -> Option<ployz_core::MachineDetails> {
    use crate::context::{Connection, ConnectionSource, SelectedConnections};
    use ployz_core::{InspectRequest, op};

    let inspect = async {
        let connection = Connection::unix(ployz_core::MachineLayout::production().socket()).ok()?;
        let mut client = crate::connect::connect_selected_with(
            SelectedConnections {
                source: ConnectionSource::LocalSocket,
                connections: vec![connection],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .ok()?;
        client
            .call::<op::Inspect>(
                InspectRequest::default(),
                crate::cluster::Call::read().waiting(crate::cluster::Wait::standard()),
            )
            .await
            .ok()
    };
    tokio::time::timeout(LOCAL_INSPECT, inspect)
        .await
        .ok()
        .flatten()
}

fn this_machine(local: Option<&ployz_core::MachineDetails>) -> Option<ThisMachine> {
    let key = local?.machine.as_ref()?.public_key;
    Some(ThisMachine {
        wireguard_key: key.to_string(),
        fingerprint: key.fingerprint(),
    })
}

fn status_record(status: &Status) -> Fields {
    let mut record = Fields::new();
    if let Some(machine) = &status.this_machine {
        record.push("wireguard key", &machine.fingerprint);
    }
    let Some(identity) = &status.identity else {
        record.push("signed in as", "no one");
        return record;
    };
    if let Some(cloud) = &identity.cloud {
        record.push("cloud", cloud);
    }
    record.push(
        "organization",
        identity
            .organization
            .as_ref()
            .map_or("?", |organization| organization.slug.as_str()),
    );
    record.push(
        "signed in as",
        identity
            .account
            .as_ref()
            .map_or(identity.credential, |account| account.email.as_str()),
    );
    if let Some(link) = &status.scope.link {
        record.push("linked from", link);
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_on_a_server_shows_the_fingerprint_device_enforce_prints() {
        let key = ployz_core::WireGuardPublicKey([3; 32]);
        let status = Status {
            this_machine: Some(ThisMachine {
                wireguard_key: key.to_string(),
                fingerprint: key.fingerprint(),
            }),
            identity: None,
            scope: Scope::default(),
            environment: None,
            staged: None,
            deploying: Vec::new(),
            attention: Vec::new(),
        };
        let mut out = Vec::new();
        status_record(&status).write(&mut out, false).unwrap();
        assert_eq!(
            anstream::adapter::strip_str(&String::from_utf8(out).unwrap()).to_string(),
            format!(
                "wireguard key = {}\nsigned in as = no one\n",
                key.fingerprint()
            )
        );
    }
}
