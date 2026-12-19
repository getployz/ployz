//! `ployz key`: CI and agent keys. Each is a grant a person signs with this computer's
//! Device: the places it may deploy to and the Volumes it may mount. The CLI makes the
//! key, resolves names through the Store, shows what it resolved, and hands the signed
//! change to every Server over its own connection.
//!
//! `ployz key add pk1_…` instead trusts an install command's key on this Server only;
//! see [`line`]. `--visitor` and `--browser` trust a key that only connects; see [`client`].

use clap::{Arg, ArgGroup, ArgMatches, Command};
use ployz_core::authority::{Grant, KeyKind, KeyName, KeyPlaces, SigningPublicKey};
use ployz_core::{
    CheckCode, DeviceCode, DeviceSet, Hint, InspectRequest, KEY_PRIOR_CAPABILITY,
    KEY_STEP_CAPABILITY, MachineId, MachineTarget, RpcError, SCOPED_KEYS_CAPABILITY,
    SetDeviceRequest, op,
};
use serde::Serialize;

use super::device::Reach;
use super::{Error, config_path, leaf_matches, route, runtime};
use crate::cli::{base, many, positional, switch, value, yes};
use crate::cluster::Call;
use crate::connect::Client;
use crate::ui::{self, Cell, Gaps, Table, Tone};

mod client;
mod line;
pub(in crate::handlers) mod login;
pub(super) mod members;
mod rotate;

pub(crate) use rotate::rotate_command;

/// What `key ls` and `key scope` show for a CI key made before every key named its
/// Environments.
const UNSCOPED: &str = "nowhere: it names no environment, so make a new key with --env";

const LEAKED: &str = "If a key leaks, run ployz key rm <code>, then deploy on a Device, answering y. \
                      Don't rotate it: rotating keeps what it deployed running.";

pub(crate) fn group(command: Command) -> Command {
    command
        .about(
            "Make and manage the keys CI and agents deploy with, or trust an install command's key",
        )
        .after_help(LEAKED)
}

pub(crate) fn add_command(command: Command) -> Command {
    scope_args(base(
        command,
        "Make a CI key, or trust the key from an install command on this Server",
    ))
    .long_about(concat!(
        "With --ci, make a CI key on every server, and print its PLOYZ_KEY once. An agent ",
        "gets its key from ployz login --agent.\n\n",
        "With --visitor or --browser, trust a key that only connects, on every server, until ",
        "it expires. It signs nothing, so it never deploys on its own.\n\n",
        "With the key from an install command (pk1_…), trust it on this Server only. Run it ",
        "on each Server that should trust it. Before a Server joins a Cluster, it replaces ",
        "the key the Server trusts to join or found one, once you confirm at this Server's ",
        "terminal.",
    ))
    .after_help(concat!(
        "Examples:\n",
        "  ployz key add --ci --env production --name github-actions\n",
        "  ployz key add --ci --env production --volume db/data\n",
        "  sudo ployz key add pk1_eyJraW5kIjoi…",
    ))
    .arg(
        positional("line", false)
            .help("The key from your install command (pk1_…), to trust on this Server")
            .conflicts_with_all(["env", "service", "volume", "name"]),
    )
    .arg(switch("ci", None).help("A key for a CI pipeline"))
    .arg(
        value("visitor", None)
            .value_name("KEY")
            .help("Let this key read your servers for 29 days, as Ployz Cloud's Remote MCP does. It changes nothing")
            .conflicts_with_all(["env", "service", "volume", "name"]),
    )
    .arg(
        value("browser", None)
            .value_name("KEY")
            .help("Let a browser with this key drive deploys you sign for 13 minutes. It never execs, tunnels or reads opened secrets")
            .conflicts_with_all(["env", "service", "volume", "name"]),
    )
    .group(
        ArgGroup::new("kind")
            .args(["line", "ci", "visitor", "browser"])
            .required(true),
    )
    .arg(yes("Trust a browser or visitor key without asking").requires("client"))
    .group(ArgGroup::new("client").args(["visitor", "browser"]))
}

pub(crate) fn scope_command(command: Command) -> Command {
    scope_args(base(
        command,
        "Change where a CI or agent key may deploy, on every server",
    ))
    .after_help(concat!(
        "The flags name the whole new grant: a volume or name the key holds and the flags ",
        "leave out is dropped. A change that only narrows the key goes through without ",
        "asking. One that widens it, drops a volume or the name, or misses a server asks ",
        "first.\n\n",
        "Examples:\n",
        "  ployz key scope mmg42klgyq --env production --service web\n",
        "  ployz key scope mmg42klgyq --add-volume db/data",
    ))
    .arg(code_arg())
    .arg(
        many("add-volume", None)
            .value_name("SERVICE/VOLUME")
            .help("Add a volume the key's deploys may mount, keeping everything else it holds")
            .conflicts_with_all(["env", "service", "volume", "name"]),
    )
    .arg(yes(
        "Fail instead of asking when the change widens the key or drops a volume or its name",
    ))
}

pub(crate) fn remove_command(command: Command) -> Command {
    base(
        command,
        "Stop trusting a CI or agent key on every server, for good",
    )
    .after_help(concat!(
        "It removes CI and agent keys, and browser and visitor keys typed in full. Remove a ",
        "device or passkey with ployz device rm.\n",
        "If the key leaked, deploy on a Device afterwards, answering y.\n\n",
        "Examples:\n",
        "  ployz key rm mmg42klgyq",
    ))
    .arg(code_arg().help("The key's code from ployz key ls, or a browser or visitor key in full"))
}

pub(crate) fn list_command(command: Command) -> Command {
    base(command, "List CI and agent keys and where each may deploy")
}

fn code_arg() -> Arg {
    positional("code", true).help("The key's code from ployz key ls")
}

/// `--env`, `--service`, `--volume`, `--name` and `--project`. `--env` is the key's
/// places, never the Environment a command addresses, so `PLOYZ_ENV` doesn't fill it.
pub(super) fn scope_args(command: Command) -> Command {
    command
        .arg(
            many("env", None)
                .value_name("ENV")
                .help("An environment the key may deploy to; repeat for more. At least one"),
        )
        .arg(
            value("service", None)
                .value_name("SERVICE")
                .help("Only this service, in the one --env"),
        )
        .arg(
            many("volume", None)
                .value_name("SERVICE/VOLUME")
                .help("A volume the key's deploys may mount, in each --env; repeat for more"),
        )
        .arg(
            value("name", None)
                .value_name("NAME")
                .help("What to call the key, such as the pipeline that holds it"),
        )
        .arg(super::place::project_arg())
}

/// Whether Cloud token `name` is CI key `code`'s.
fn ci_token_of(name: &str, code: DeviceCode) -> bool {
    name == format!("ci {code}") || name.ends_with(&format!(" ({code})"))
}

/// This computer's sign-in, as a Cloud credential, or `None` when it isn't signed in.
async fn person(leaf: &ArgMatches) -> Result<Option<crate::cloud::account::Credential>, Error> {
    let store = crate::cloud::login::CredentialStore::beside(&config_path(leaf)?);
    match crate::cloud::login::signed_in(&store).await {
        Ok(signed_in) => Ok(Some(crate::cloud::account::Credential::Device(signed_in))),
        Err(crate::cloud::login::LoginError::SignedOut) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Revoke CI key `code`'s Cloud tokens, when this computer is signed in to Cloud. Says
/// so when it can't, and returns what it revoked: `None` when Cloud didn't confirm it.
pub(super) async fn revoke_ci_tokens(leaf: &ArgMatches, code: DeviceCode) -> Option<Vec<String>> {
    let revoke = async {
        let Some(person) = person(leaf).await? else {
            return Ok(None);
        };
        let listed = crate::cloud::account::credentials(&person).await?;
        let mut revoked = Vec::new();
        for token in listed.tokens.iter().filter(|token| {
            token.kind == crate::cloud::account::TokenKind::Cli && ci_token_of(&token.name, code)
        }) {
            crate::cloud::account::remove_token(&person, &token.id).await?;
            revoked.push(token.id.clone());
        }
        Ok::<_, Error>(Some(revoked))
    };
    match revoke.await {
        Ok(Some(revoked)) => Some(revoked),
        Ok(None) => {
            ui::note(format_args!(
                "This computer isn't signed in to Ployz Cloud, so if key {code} is a CI key, its Cloud token may still work. Revoke it in Ployz Cloud under Organization → Tokens."
            ));
            Some(Vec::new())
        }
        Err(error) => {
            ui::warn(format!(
                "Couldn't confirm Ployz Cloud revoked key {code}'s token ({error}), so it may still work in Cloud. Revoke it under Organization → Tokens."
            ));
            None
        }
    }
}

/// `ployz key add pk1_…` trusts a key from an install command on this Server.
pub(crate) fn add(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    person_makes_keys()?;
    let leaf = leaf_matches(root);
    if let Some(typed) = client::typed(leaf) {
        return client::add(root, typed?, out);
    }
    match leaf.get_one::<String>("line") {
        Some(typed) => line::add(leaf, typed, out),
        None => Err(super::unavailable::feature("Making a CI key")),
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "authority: a key an agent makes would outlive what its person allowed"
)]
fn person_makes_keys() -> Result<(), Error> {
    if !ui::agent_issued() {
        return Ok(());
    }
    Err(Error::coded(
        ployz_core::RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        "Only a person makes keys, from their own terminal. Nothing made.",
    ))
}

pub(crate) fn list(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    runtime()?.block_on(async {
        let mut client = route::connect(leaf, context(leaf)).await?;
        let reach = Reach::of(&mut client).await?;
        let (answers, gaps) = reach
            .fan_out(|machine_id| grants_on(client.clone(), machine_id))
            .await;
        let rows = listed(&answers);
        let mut table = Table::new(
            [
                "KEY",
                "KIND",
                "NAME",
                "DEPLOYS TO",
                "VOLUMES",
                "SERVERS",
                "MISSING ON",
            ],
            "No CI or agent keys.",
        );
        for row in &rows {
            let missing = row
                .missing
                .iter()
                .map(|machine_id| reach.name(machine_id))
                .collect::<Vec<_>>()
                .join(", ");
            let tone = match row.missing.is_empty() {
                true => Tone::Good,
                false => Tone::Change,
            };
            table.row([
                Cell::from(row.grant.key.code().to_string()),
                Cell::from(KeyKind::from(row.grant.kind).to_string()),
                Cell::from(
                    row.grant
                        .name
                        .as_ref()
                        .map(KeyName::to_string)
                        .unwrap_or_default(),
                ),
                Cell::from(places_label(&row.grant.scope.places)),
                Cell::from(
                    row.grant
                        .volumes
                        .iter()
                        .map(|volume| volume.name.to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                Cell::status(format!("{} of {}", row.machines.len(), answers.len()), tone),
                Cell::from(missing),
            ]);
        }
        out.fanout("keys", &rows, &reach.named(gaps), || ui::rows(&table))
            .map_err(Into::into)
    })
}

async fn grants_on(client: Client, machine_id: MachineId) -> Result<Option<Vec<Grant>>, RpcError> {
    let target = MachineTarget::from(&machine_id);
    if !client
        .supports(Some(&target), SCOPED_KEYS_CAPABILITY)
        .await
        .map_err(crate::connect::rpc_error)?
    {
        return Ok(None);
    }
    let details = client
        .call_shared::<op::Inspect>(InspectRequest::default(), Call::once().to(&target))
        .await
        .map_err(crate::connect::rpc_error)?;
    Ok(Some(
        details.grants.into_iter().map(|held| held.grant).collect(),
    ))
}

/// One grant as a set of Servers holds it. A key whose grant differs between Servers,
/// such as one a scope change missed, gets a row per grant.
#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    grant: Grant,
    machines: Vec<MachineId>,
    missing: Vec<MachineId>,
}

fn listed(answers: &[(MachineId, Vec<Grant>)]) -> Vec<Listed> {
    let mut rows: Vec<Listed> = Vec::new();
    for (machine_id, grants) in answers {
        for grant in grants {
            match rows.iter_mut().find(|row| &row.grant == grant) {
                Some(row) => row.machines.push(*machine_id),
                None => rows.push(Listed {
                    grant: grant.clone(),
                    machines: vec![*machine_id],
                    missing: Vec::new(),
                }),
            }
        }
    }
    for row in &mut rows {
        row.missing = answers
            .iter()
            .map(|(machine_id, _)| *machine_id)
            .filter(|machine_id| !row.machines.contains(machine_id))
            .collect();
    }
    rows
}

fn places_label(places: &KeyPlaces) -> String {
    match places {
        KeyPlaces::Unscoped => UNSCOPED.to_owned(),
        KeyPlaces::Only(places) => places
            .iter()
            .map(|place| match &place.service {
                Some(service) => format!("{} in {}", service.name, place.namespace),
                None => place.namespace.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

#[derive(Serialize)]
pub(super) struct Answer {
    machine_id: MachineId,
    server: String,
    #[serde(flatten)]
    outcome: DeviceSet,
}

fn answered(reach: &Reach, answers: Vec<(MachineId, DeviceSet)>) -> Vec<Answer> {
    answers
        .into_iter()
        .map(|(machine_id, outcome)| Answer {
            server: reach.name(&machine_id),
            machine_id,
            outcome,
        })
        .collect()
}

pub(super) fn results(servers: &[Answer]) -> Table {
    let mut table = Table::new(["SERVER", "RESULT"], "No server changed.");
    for answer in servers {
        let result = match answer.outcome {
            DeviceSet::Approved { .. } => "trusted",
            DeviceSet::AlreadyApproved { .. } => "already trusted",
            DeviceSet::Removed { .. } => "removed",
            DeviceSet::NotPresent { .. } => "not present",
        };
        table.row([Cell::from(&answer.server), Cell::status(result, Tone::Good)]);
    }
    table
}

fn context(leaf: &ArgMatches) -> Option<&str> {
    leaf.get_one::<String>("context").map(String::as_str)
}

/// The code typed, as `ployz key ls` shows it or in full.
fn typed_code(leaf: &ArgMatches) -> Result<DeviceCode, Error> {
    let typed = leaf.get_one::<String>("code").expect("code is required");
    DeviceCode::parse(typed).or_else(|named| {
        CheckCode::parse(typed)
            .map(|check| check.code())
            .map_err(|_| Error::from(named))
    })
}

/// Stop trusting a CI or agent key on every Member, by its full key, or a browser or visitor
/// key typed in full. A code that names a Device or passkey is refused: `ployz device rm`
/// removes those. Each Member refuses the removal itself where the key is a Device.
pub(crate) fn remove(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let typed = leaf.get_one::<String>("code").expect("code is required");
    if let Ok(key) = ployz_core::ClientKey::parse(typed) {
        return client::remove(leaf, key, out);
    }
    let code = typed_code(leaf)?;
    remove_key(leaf, code)?.answer(code, out)
}

pub(super) enum Removing {
    Unread(Gaps),
    Removed {
        servers: Vec<Answer>,
        gaps: Gaps,
        cloud_tokens: Option<Vec<String>>,
    },
}

impl Removing {
    pub(super) fn answer(self, code: DeviceCode, out: ui::Answer) -> Result<ui::Done, Error> {
        match self {
            Self::Unread(unread) => out.fanout("servers", &None::<Vec<Answer>>, &unread, || {
                ui::note(format_args!(
                    "No server that answered holds a CI or agent key {code}. Nothing was removed."
                ));
            }).map_err(Into::into),
            Self::Removed {
                servers,
                gaps,
                cloud_tokens,
            } => {
                let done = out.fanout("servers", &servers, &gaps, || {
                    ui::rows(&results(&servers));
                    if cloud_tokens
                        .as_ref()
                        .is_some_and(|tokens| !tokens.is_empty())
                    {
                        ui::note("Revoked its Ployz Cloud token.");
                    }
                })?;
                cloud_tokens.map(|_| done).ok_or_else(Error::partial)
            }
        }
    }
}

pub(super) fn remove_key(leaf: &ArgMatches, code: DeviceCode) -> Result<Removing, Error> {
    runtime()?.block_on(async {
        let mut client = route::connect_full(leaf, context(leaf)).await?;
        let reach = Reach::every_member(&mut client).await?;
        let (seen, unread) = reach
            .fan_out(|machine_id| seen_on(client.clone(), machine_id, code))
            .await;
        let unread = reach.named(unread);
        let Some(key) = grant_key(code, &seen)? else {
            if unread.is_complete() {
                return Err(Error::not_found(format!(
                    "No server holds a CI or agent key {code}. Nothing was removed."
                ))
                .hint(Hint::Next("ployz key ls".to_owned())));
            }
            return Ok(Removing::Unread(unread));
        };
        let (removed, gaps) = remove_everywhere(&client, &reach, key).await;
        let servers = answered(&reach, removed);
        let cloud_tokens = revoke_ci_tokens(leaf, code).await;
        Ok(Removing::Removed {
            servers,
            gaps,
            cloud_tokens,
        })
    })
}

/// What one Member holds under a code.
struct Seen {
    /// The CI and agent keys it trusts or removed for good under the code, in full.
    keys: Vec<SigningPublicKey>,
    /// Whether it trusts a Device or passkey under the code.
    personal: bool,
}

async fn seen_on(
    client: Client,
    machine_id: MachineId,
    code: DeviceCode,
) -> Result<Option<Seen>, RpcError> {
    let target = MachineTarget::from(&machine_id);
    if !client
        .supports(Some(&target), KEY_STEP_CAPABILITY)
        .await
        .map_err(crate::connect::rpc_error)?
    {
        return Ok(None);
    }
    let details = client
        .call_shared::<op::Inspect>(InspectRequest::default(), Call::once().to(&target))
        .await
        .map_err(crate::connect::rpc_error)?;
    let personal = details.devices.iter().any(|key| key.code() == code)
        || details
            .passkeys
            .iter()
            .any(|trusted| trusted.passkey.code() == code);
    let held = details
        .grants
        .iter()
        .map(|trusted| trusted.grant.key)
        .filter(|key| key.code() == code);
    // A key removed for good stays named in full, so a run again reaches the Members the
    // first missed. Only one removed as a CI or agent key counts: a Device's, or one
    // removed before Members kept which, is no evidence of a grant.
    let removed = details
        .removed_grants
        .iter()
        .copied()
        .filter(|key| key.code() == code);
    Ok(Some(Seen {
        keys: held.chain(removed).collect(),
        personal,
    }))
}

/// The one CI or agent key the Members that answered name under `code`, `None` when they
/// name none.
///
/// # Errors
/// Refuses a Device's or passkey's code, and one naming two keys.
fn grant_key(
    code: DeviceCode,
    seen: &[(MachineId, Seen)],
) -> Result<Option<SigningPublicKey>, Error> {
    if seen.iter().any(|(_, seen)| seen.personal) {
        return Err(Error::conflict(format!(
            "{code} is a device or passkey, not a CI or agent key. Nothing was removed."
        ))
        .hint(Hint::Next(format!("ployz device rm {code}"))));
    }
    let mut keys: Vec<SigningPublicKey> = Vec::new();
    for key in seen.iter().flat_map(|(_, seen)| &seen.keys) {
        if !keys.contains(key) {
            keys.push(*key);
        }
    }
    match keys.as_slice() {
        [] => Ok(None),
        [key] => Ok(Some(*key)),
        _ => Err(Error::conflict(format!(
            "Code {code} names more than one key on your servers. Nothing was removed."
        ))),
    }
}

/// Remove `key` for good on every Member `reach` covers, wherever it isn't a Device. A
/// Member too old to refuse a Device's key is left out.
pub(super) async fn remove_everywhere(
    client: &Client,
    reach: &Reach,
    key: SigningPublicKey,
) -> (Vec<(MachineId, DeviceSet)>, Gaps) {
    let (answers, gaps) = reach
        .fan_out(|machine_id| remove_on(client.clone(), machine_id, key))
        .await;
    (answers, reach.named(gaps))
}

async fn remove_on(
    client: Client,
    machine_id: MachineId,
    key: SigningPublicKey,
) -> Result<Option<DeviceSet>, RpcError> {
    let target = MachineTarget::from(&machine_id);
    if !client
        .supports(Some(&target), KEY_PRIOR_CAPABILITY)
        .await
        .map_err(crate::connect::rpc_error)?
    {
        return Ok(None);
    }
    client
        .call_shared::<op::SetDevice>(
            SetDeviceRequest::RemoveGrant { key, retired: None },
            Call::once().to(&target),
        )
        .await
        .map_err(crate::connect::rpc_error)
        .map(Some)
}
