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
use ployz_client::lost::{Found, Held, Lost, Unsure};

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
struct KeyHolders {
    servers: usize,
    copies: usize,
    unreported: usize,
    servers_only: bool,
}

impl From<crate::recovery_copy::Holders> for KeyHolders {
    fn from(holders: crate::recovery_copy::Holders) -> Self {
        Self {
            servers: holders.servers,
            copies: holders.copies.len(),
            unreported: holders.unreported,
            servers_only: holders.servers_only(),
        }
    }
}

/// Deleted Volume data that stays in one Server's Trash until a person deletes it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct WaitingTrash {
    server: String,
    entries: usize,
    used_bytes: u64,
    /// The command that deletes it, on the Server itself when signed out.
    next: String,
}

impl WaitingTrash {
    /// What of `trash` waits on `server`, or `None` when nothing does.
    fn of(server: &str, trash: &ployz_core::TrashList, signed_in: bool) -> Option<Self> {
        let waiting: Vec<u64> = (trash.entries.iter())
            .filter(|entry| entry.waits)
            .map(|entry| entry.used_bytes)
            .collect();
        (!waiting.is_empty()).then(|| Self {
            server: server.to_owned(),
            entries: waiting.len(),
            used_bytes: waiting.into_iter().fold(0, u64::saturating_add),
            next: if signed_in {
                format!(
                    "ployz volume trash empty --server {}",
                    shell_words::quote(server)
                )
            } else {
                "sudo ployz volume trash empty".to_owned()
            },
        })
    }
}

const ONLY_SERVERS: &str = "Only your Servers hold the Sealing Key. If they're lost, every \
     secret and backup is lost. Keep a copy on a passkey in Ployz Cloud, or pin the key on this \
     computer once with ployz device pin --connect ssh://USER@SERVER.";

#[derive(Serialize)]
struct Status {
    #[serde(skip_serializing_if = "Option::is_none")]
    this_machine: Option<ThisMachine>,
    identity: Option<Identity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sealing_key: Option<KeyHolders>,
    /// Each Server whose Trash holds data only a person deletes.
    trash: Vec<WaitingTrash>,
    /// The Services only a Server that is gone ran, but for those a person had stopped and
    /// previews, or `None` when that can't be told from here.
    lost: Option<Vec<Lost>>,
    /// The Servers that may be up though they didn't say what they run.
    unsure: Vec<Unsure>,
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
    let (holders, trash, Found { lost, unsure }) =
        runtime.block_on(cluster(matches, identity.is_some()));
    let sealing_key = holders.map(KeyHolders::from);
    let status = Status {
        this_machine,
        identity,
        sealing_key,
        trash,
        lost,
        unsure,
        scope: scope(matches)?,
        environment: None,
        staged: None,
        deploying: Vec::new(),
        attention: Vec::new(),
    };
    let followed = Next::new(&status, hint);
    let done = out.fields(&followed, &status_record(&status))?;
    if status
        .sealing_key
        .as_ref()
        .is_some_and(|holders| holders.servers_only)
    {
        crate::ui::warn(ONLY_SERVERS);
    }
    followed.say();
    Ok(done)
}

const CLUSTER_WITHIN: Duration = Duration::from_secs(10);

/// Who holds the Sealing Key, or `None` when no Cluster answers in time, what waits in the
/// Trash of each Server that answers, and what none of them runs any longer.
async fn cluster(
    matches: &ArgMatches,
    signed_in: bool,
) -> (
    Option<crate::recovery_copy::Holders>,
    Vec<WaitingTrash>,
    Found,
) {
    let connect = super::route::connect_or_none(matches, None);
    let Ok(Ok(Some(mut client))) = tokio::time::timeout(CLUSTER_WITHIN, connect).await else {
        return (None, Vec::new(), Found::default());
    };
    let mut asked = client.clone();
    let mut reading = client.clone();
    let lost = tokio::time::timeout(CLUSTER_WITHIN, async {
        let within = crate::connect::observe_read_timeout();
        let live = (ployz_client::patch::read_live_within(&mut reading, within).await).ok()?;
        let mut found = ployz_client::lost::read(&reading, &live).await;
        if let Some(lost) = &mut found.lost {
            lost.retain(|lost| !matches!(lost.held, Some(Held::Stopped | Held::Preview)));
        }
        Some(found)
    });
    let holders = tokio::time::timeout(
        CLUSTER_WITHIN,
        crate::recovery_copy::read_holders(&mut client),
    );
    let (holders, trash, lost) = tokio::join!(holders, waiting_trash(&mut asked, signed_in), lost);
    let lost = lost.ok().flatten().unwrap_or_default();
    (holders.ok().and_then(Result::ok), trash, lost)
}

async fn waiting_trash(client: &mut crate::connect::Client, signed_in: bool) -> Vec<WaitingTrash> {
    use ployz_core::{Claim, MachineTarget, TRASH_WAITS_CAPABILITY, op};

    let Ok(Ok(machines)) = tokio::time::timeout(CLUSTER_WITHIN, client.machines()).await else {
        return Vec::new();
    };
    let client = &*client;
    let asked = (machines.iter())
        .filter(|seen| seen.machine.runtime.claim(TRASH_WAITS_CAPABILITY) == Claim::Advertises)
        .map(|seen| async move {
            let target = MachineTarget::from(&seen.machine.id);
            let read = client.call_shared::<op::ListTrash>(
                ployz_core::ListTrashRequest {},
                crate::cluster::Call::once().to(&target).while_answering(),
            );
            let trash = tokio::time::timeout(CLUSTER_WITHIN, read)
                .await
                .ok()?
                .ok()?;
            WaitingTrash::of(seen.machine.name.as_str(), &trash, signed_in)
        });
    futures_util::future::join_all(asked)
        .await
        .into_iter()
        .flatten()
        .collect()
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
    if let Some(holders) = &status.sealing_key {
        record.push("sealing key", held_by(holders));
    }
    for waiting in &status.trash {
        record.push(
            format!("trash on {}", waiting.server),
            format!(
                "{} deleted volume{} ({}) until you delete {}: {}",
                waiting.entries,
                if waiting.entries == 1 { "" } else { "s" },
                super::shared::disk::size(waiting.used_bytes),
                if waiting.entries == 1 { "it" } else { "them" },
                waiting.next
            ),
        );
    }
    let mut places = std::collections::BTreeMap::<_, Vec<&Lost>>::new();
    for lost in status.lost.iter().flatten() {
        (places.entry((&lost.namespace, &lost.server)))
            .or_default()
            .push(lost);
    }
    for ((namespace, _), lost) in places {
        if let [first, ..] = lost[..] {
            record.push(
                format!("not running in {namespace}"),
                format!(
                    "{} Next: {}",
                    super::deploy::lost::only_ran(&lost).join(" "),
                    super::deploy::lost::deploy_command(first)
                ),
            );
        }
    }
    for line in super::deploy::lost::cant_tell(&status.unsure) {
        record.push("servers", line);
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

fn held_by(holders: &KeyHolders) -> String {
    let servers = match holders.servers {
        1 => "1 server".to_owned(),
        count => format!("{count} servers"),
    };
    let copies = match holders.copies {
        0 => "no copies".to_owned(),
        1 => "1 copy".to_owned(),
        count => format!("{count} copies"),
    };
    let unreported = match holders.unreported {
        0 => String::new(),
        count => format!(" ({count} too old to count copies)"),
    };
    format!("held by {servers} and {copies}{unreported}")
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
            sealing_key: None,
            trash: Vec::new(),
            lost: None,
            unsure: Vec::new(),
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

    /// Only what waits for a person is counted, with a command that clears it where the
    /// caller is.
    #[test]
    fn status_names_the_command_that_clears_waiting_trash() {
        let entry = |id: char, waits: bool| {
            serde_json::json!({"id": id.to_string().repeat(26), "place": "root", "name": "app_data",
                "trashed_at": 0, "expires_at": 0, "used_bytes": 5, "waits": waits})
        };
        let list = |entries: Vec<serde_json::Value>| {
            serde_json::from_value::<ployz_core::TrashList>(
                serde_json::json!({ "entries": entries }),
            )
            .unwrap()
        };
        let mixed = list(vec![entry('a', true), entry('b', false), entry('c', true)]);
        assert_eq!(
            WaitingTrash::of("web-1", &mixed, true),
            Some(WaitingTrash {
                server: "web-1".to_owned(),
                entries: 2,
                used_bytes: 10,
                next: "ployz volume trash empty --server web-1".to_owned(),
            })
        );
        assert_eq!(
            WaitingTrash::of("web-1", &list(vec![entry('b', false)]), true),
            None
        );
    }
}
