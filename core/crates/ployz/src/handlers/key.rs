//! `ployz key`: CI and agent keys. Each is a grant a person signs with this computer's
//! Device: the places it may deploy to and the Volumes it may mount. The CLI makes the
//! key, resolves names through the Store, shows what it resolved, and hands the signed
//! change to every Server over its own connection.
//!
//! `ployz key add pk1_…` instead trusts an install command's key on this Server only;
//! see [`line`].

use std::collections::BTreeMap;

use clap::{Arg, ArgGroup, ArgMatches, Command};
use ployz_core::authority::{
    GRANT_MOVED, Grant, GrantKind, GrantVolume, KeyChange, KeyKind, KeyName, KeyPlace, KeyPlaces,
    KeyScope, NewKey, Prior, SigningPublicKey, Timestamp,
};
use ployz_core::{
    CheckCode, DeviceCode, DeviceKey, DeviceSet, Hint, InspectRequest, KEY_PRIOR_CAPABILITY,
    KEY_STEP_CAPABILITY, MachineFailure, MachineId, MachineTarget, Retired, RpcError, RpcErrorCode,
    SCOPED_KEYS_CAPABILITY, SetDeviceRequest, op,
};
use serde::Serialize;

use super::device::Reach;
use super::{Error, config_path, leaf_matches, route, runtime};
use crate::cli::{base, many, positional, switch, value, yes};
use crate::cluster::Call;
use crate::connect::Client;
use crate::device::{self, DeviceSigning};
use crate::ui::{self, Cell, Gaps, Table, Tone};

mod line;
pub(in crate::handlers) mod login;
pub(super) mod members;
mod repoint;
mod rotate;
mod wanted;

pub(in crate::handlers) use repoint::{Replaced, lineage, repoint};
pub(crate) use rotate::{rotate, rotate_command};

use members::{Bundle, Member, Roster};
use wanted::{Typed, Wanted};

/// How many times `key scope` reads again after a Server says the grant moved.
const ROUNDS: usize = 3;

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
    .group(ArgGroup::new("kind").args(["line", "ci"]).required(true))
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
        "It removes only CI and agent keys. Remove a device or passkey with ployz device rm.\n",
        "If the key leaked, deploy on a Device afterwards, answering y.\n\n",
        "Examples:\n",
        "  ployz key rm mmg42klgyq",
    ))
    .arg(code_arg())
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
        .arg(super::store::project_arg())
}

pub(crate) fn add(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    person_makes_keys()?;
    let leaf = leaf_matches(root);
    if let Some(typed) = leaf.get_one::<String>("line") {
        return line::add(leaf, typed, out);
    }
    let (mut made, gaps) = make(root, GrantKind::Ci, |_| Ok(()))?;
    let seed = <[u8; 32]>::try_from(hex::decode(&made.ployz_key).expect("a made key is hex"))
        .expect("a made key is 32 bytes");
    made.cloud_token = register(leaf, &seed, made.name.as_ref(), &made.environments)?;
    let partial = !gaps.is_complete();
    out.fanout("key", &made, &gaps, || {
        ui::rows(&results(&made.servers));
        ui::stream(format_args!("PLOYZ_KEY={}", made.ployz_key));
        ui::note("Store PLOYZ_KEY as a secret where the key deploys from. It isn't shown again.");
        if partial {
            ui::note(format_args!(
                "To trust it on the servers that missed it, run ployz key scope {} with the same flags.",
                made.code
            ));
        }
    }).map_err(Into::into)
}

/// How long a CI key's Cloud token lasts, the longest Cloud gives one.
const CI_TOKEN_DAYS: u16 = 365;

/// What Cloud calls CI key `code`'s token, so `ployz key rm` finds it: within Cloud's 64
/// UTF-16 units, the key's name cut short to keep the code.
fn ci_token_name(code: DeviceCode, name: Option<&KeyName>) -> String {
    let suffix = format!(" ({code})");
    let room = 64 - suffix.encode_utf16().count();
    let mut kept = String::new();
    for c in name.map_or("", |name| name.as_str().trim()).chars() {
        if kept.encode_utf16().count() + c.len_utf16() > room {
            break;
        }
        kept.push(c);
    }
    let kept = kept.trim_end();
    if kept.is_empty() {
        format!("ci {code}")
    } else {
        format!("{kept}{suffix}")
    }
}

/// The one Environment a CI key's Cloud token is held to, as `register` binds it: `None`
/// for a key with several, which Cloud holds to none.
pub(super) fn cloud_environment(places: &KeyPlaces) -> Option<uuid::Uuid> {
    match places {
        KeyPlaces::Only(places) => match places.as_slice() {
            [one] => Some(one.environment),
            _ => None,
        },
        KeyPlaces::Unscoped => None,
    }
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

/// Give the CI key `seed` its Cloud token, so `PLOYZ_KEY` alone acts in Ployz Cloud,
/// held to its one Environment when it names one. Cloud keeps only the hash of the token
/// the key derives. A key that has one already keeps it. `None` when this computer isn't
/// signed in to Cloud.
///
/// # Errors
/// Returns Cloud's failure, after saying the key is trusted on the Servers that answered.
pub(super) fn register(
    leaf: &ArgMatches,
    seed: &[u8; 32],
    name: Option<&KeyName>,
    places: &[uuid::Uuid],
) -> Result<Option<String>, Error> {
    let code = SigningPublicKey::from(device::key::public(seed)).code();
    let runtime = runtime()?;
    let refused = |error: crate::cloud::login::LoginError| {
        ui::warn(format!(
            "Every server that answered trusts CI key {code}, but Ployz Cloud refused it, so it can't deploy through Cloud. Run ployz key rm {code}, then make it again."
        ));
        Error::from(error)
    };
    let Some(person) = runtime.block_on(person(leaf))? else {
        return Ok(None);
    };
    let listed = runtime
        .block_on(crate::cloud::account::credentials(&person))
        .map_err(refused)?;
    if let Some(held) = listed.tokens.iter().find(|token| {
        token.kind == crate::cloud::account::TokenKind::Cli && ci_token_of(&token.name, code)
    }) {
        return Ok(Some(held.id.clone()));
    }
    let ci = crate::cloud::account::CiToken {
        secret_hash: crate::ci_key::token_hash(&crate::ci_key::cloud_token(seed)),
        environment_id: match places {
            [one] => Some(one.to_string()),
            _ => None,
        },
    };
    let token = runtime
        .block_on(crate::cloud::account::new_token(
            &person,
            &ci_token_name(code, name),
            crate::cloud::account::TokenKind::Cli,
            CI_TOKEN_DAYS,
            Some(&ci),
        ))
        .map_err(refused)?;
    Ok(Some(token.id))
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

/// Make a key of `kind` with the scope the flags name: show it, ask, sign its Grant with
/// this computer's Device and send it to every Server. `ployz login --agent` makes the
/// agent key this way.
///
/// # Errors
/// Returns why the scope can't be resolved, a declined or unasked question, or why no
/// Server could be reached; a Server that missed it is in the gaps.
/// Make a key of `kind` on every Server, once `check` accepts the Members the connection
/// reached, by ID and name.
pub(super) fn make(
    root: &ArgMatches,
    kind: GrantKind,
    check: impl FnOnce(&[(MachineId, String)]) -> Result<(), Error>,
) -> Result<(Made, Gaps), Error> {
    person_makes_keys()?;
    let leaf = leaf_matches(root);
    let typed = Typed::of(leaf)?;
    if kind == GrantKind::Ci && runtime()?.block_on(person(leaf))?.is_none() {
        return Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "A CI key deploys through Ployz Cloud, and this computer isn't signed in to it. \
             Sign in, then make the key. Nothing made.",
        )
        .hint(Hint::Next("ployz login".into())));
    }
    let signing = own_signing(leaf)?;
    let store = super::store::store(root)?;
    let places = wanted::places(&store, &typed)?;
    let environments = places
        .iter()
        .map(|resolved| resolved.place.environment)
        .collect();
    let runtime = runtime()?;
    let mut client = runtime.block_on(route::connect_full(leaf, context(leaf)))?;
    let roster = runtime.block_on(Roster::read(&mut client))?;
    roster.require_all()?;
    check(
        &roster
            .members
            .iter()
            .map(|member| (member.key.id, member.name.clone()))
            .collect::<Vec<_>>(),
    )?;
    let cluster = roster.cluster()?;
    let wanted = wanted::wanted(
        &store,
        &typed,
        places,
        (roster.trusted()?, cluster),
        &mut |asked| {
            runtime
                .block_on(client.admitted_at(vec![asked]))
                .pop()
                .flatten()
        },
    )?;
    let seed = device::key::generate();
    let public = SigningPublicKey::from(device::key::public(&seed));
    show(kind, public, &wanted, &roster);
    ui::confirm(
        &format!("Make {} key {}?", KeyKind::from(kind), public.code()),
        |unasked| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!("Making a key needs your yes, and {unasked}. Nothing changed."),
            )
        },
        "Nothing changed.",
    )?;
    let change = KeyChange::Trust {
        key: new_key(kind, public, &wanted),
        members: roster.members.iter().map(|member| member.key).collect(),
        prior: None,
    };
    let bundle = Bundle::sign(&signing, cluster, vec![change])?;
    let (answers, gaps) = runtime.block_on(bundle.send(&client, &roster.reach));
    let made = Made {
        code: public.code(),
        kind,
        name: wanted.name,
        ployz_key: hex::encode(seed),
        servers: answered(&roster.reach, answers),
        environments,
        cloud_token: None,
    };
    Ok((made, gaps))
}

/// Say what a new key may do before the person signs it.
fn show(kind: GrantKind, key: SigningPublicKey, wanted: &Wanted, roster: &Roster) {
    let named = wanted
        .name
        .as_ref()
        .map(|name| format!(" ({name})"))
        .unwrap_or_default();
    ui::note(format_args!(
        "{} key {}{named} can deploy to:",
        KeyKind::from(kind),
        DeviceKey::from(key).check_code()
    ));
    for line in &wanted.shown {
        ui::note(format_args!("  {line}"));
    }
    ui::note(format_args!("Trusted on: {}.", roster.names()));
}

fn new_key(kind: GrantKind, key: SigningPublicKey, wanted: &Wanted) -> Box<NewKey> {
    let (scope, volumes, name) = (
        wanted.scope.clone(),
        wanted.volumes.clone(),
        wanted.name.clone(),
    );
    Box::new(match kind {
        GrantKind::Ci => NewKey::Ci {
            key,
            scope,
            volumes,
            name,
        },
        GrantKind::Agent => NewKey::Agent {
            key,
            scope,
            volumes,
            name,
        },
    })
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
        RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        "Only a person makes keys, from their own terminal. Nothing made.",
    ))
}

/// This computer's Device, which alone signs a key change here. A CI or agent key in
/// `PLOYZ_KEY` never makes or changes keys.
fn own_signing(leaf: &ArgMatches) -> Result<DeviceSigning, Error> {
    if std::env::var_os(crate::env::KEY).is_some() {
        return Err(Error::usage(
            "PLOYZ_KEY is set, but a CI or agent key can't make or change keys. Unset it and run this from your own computer.",
        ));
    }
    DeviceSigning::load(&device::key::path(&config_path(leaf)?))?.ok_or_else(|| {
        Error::conflict(
            "Making or changing a key needs this computer's approved device. Nothing changed.",
        )
        .hint(Hint::Next(
            "ployz device approve --this-device --connect ssh://root@HOST".to_owned(),
        ))
    })
}

pub(crate) fn scope(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let code = typed_code(leaf)?;
    let asked = Asked::of(leaf)?;
    let signing = own_signing(leaf)?;
    let store = super::store::store(root)?;
    let yes = leaf.get_flag("yes");
    let runtime = runtime()?;
    let mut client = runtime.block_on(route::connect_full(leaf, context(leaf)))?;
    let mut settled: BTreeMap<MachineId, (String, DeviceSet)> = BTreeMap::new();
    let mut resolved: Option<Vec<wanted::Resolved>> = None;
    for round in 1..=ROUNDS {
        let roster = runtime.block_on(Roster::read(&mut client))?;
        let (key, kind) = held_key(&roster.members, code)?;
        let trusted = (roster.trusted()?, roster.cluster()?);
        let wanted = match &asked {
            Asked::Whole(typed) => {
                let places = match resolved.take() {
                    Some(places) => places,
                    None => wanted::places(&store, typed)?,
                };
                let wanted =
                    wanted::wanted(&store, typed, places.clone(), trusted, &mut |asked| {
                        runtime
                            .block_on(client.admitted_at(vec![asked]))
                            .pop()
                            .flatten()
                    })?;
                resolved = Some(places);
                wanted
            }
            Asked::Add(volumes) => wanted::added(
                &store,
                code,
                newest_grant(&roster.members, code)?,
                volumes,
                trusted,
                &mut |asked| {
                    runtime
                        .block_on(client.admitted_at(vec![asked]))
                        .pop()
                        .flatten()
                },
            )?,
        };
        let held: Vec<(&Member, Option<&Grant>)> = roster
            .members
            .iter()
            .map(|member| (member, member.grant(code).map(|held| &held.grant)))
            .collect();
        let after = Contents::wanted(&wanted);
        let before = before(&held);
        let changes = edits(kind, key, &wanted, &held);
        if changes.is_empty() {
            let scoped = scoped(code, before, after, &settled);
            return finish_scope(&scoped, &roster.gaps, out);
        }
        show_change(code, &before, &after, &roster);
        // Asked again each round: a grant that moved is a new change to read.
        let grants: Vec<Option<&Grant>> = held.iter().map(|(_, grant)| *grant).collect();
        if let Consent::Ask(why) = consent(code, &grants, roster.gaps.is_complete(), &after, yes)? {
            ui::confirm(
                &format!("Change key {code}?"),
                |unasked| why.refusal(code, Some(unasked)),
                "Nothing changed.",
            )?;
        }
        let bundle = Bundle::sign(&signing, roster.cluster()?, changes)?;
        let (answers, mut gaps) = runtime.block_on(bundle.send(&client, &roster.reach));
        for (machine_id, set) in answers {
            settled.insert(machine_id, (roster.reach.name(&machine_id), set));
        }
        settled.retain(|machine_id, _| {
            !gaps
                .failures
                .iter()
                .any(|failure| failure.machine_id == *machine_id)
        });
        let moved = gaps.failures.iter().any(grant_moved);
        if !moved || round == ROUNDS {
            // A Member the read missed may still hold the old grant.
            let unread = |machine_id: &MachineId| !settled.contains_key(machine_id);
            let failures: Vec<_> = roster
                .gaps
                .failures
                .iter()
                .filter(|failure| unread(&failure.machine_id))
                .cloned()
                .collect();
            let omitted: Vec<_> = roster.gaps.omitted.iter().copied().filter(unread).collect();
            gaps.extend(&failures, &omitted);
            let moves = |held: &Held| {
                held.grant.as_ref().is_some_and(|grant| {
                    cloud_environment(&grant.scope.places) != cloud_environment(&after.scope.places)
                })
            };
            if kind == GrantKind::Ci && before.iter().any(moves) {
                ui::note(format_args!(
                    "This changes only what your servers trust. Key {code}'s Ployz Cloud token still acts where it did. Run ployz key rotate {code} to move that too."
                ));
            }
            let scoped = scoped(code, before, after, &settled);
            return finish_scope(&scoped, &gaps, out);
        }
        ui::note("A server's copy of the key changed while this ran. Reading it again.");
    }
    unreachable!("the last round returns")
}

enum Asked {
    Whole(Typed),
    Add(Vec<(ployz_core::ServiceName, ployz_core::ServiceVolumeReference)>),
}

impl Asked {
    fn of(leaf: &ArgMatches) -> Result<Self, Error> {
        match leaf.get_many::<String>("add-volume") {
            Some(added) => Ok(Self::Add(
                added
                    .map(|typed| wanted::volume(typed))
                    .collect::<Result<_, _>>()?,
            )),
            None => Ok(Self::Whole(Typed::of(leaf)?)),
        }
    }
}

fn newest_grant(members: &[Member], code: DeviceCode) -> Result<&Grant, Error> {
    members
        .iter()
        .filter_map(|member| member.grant(code))
        .map(|held| &held.grant)
        .max_by_key(|grant| grant.issued_at.as_millis())
        .ok_or_else(|| {
            Error::not_found(format!(
                "No server holds a CI or agent key {code}. Nothing changed."
            ))
        })
}

/// Whether a Member refused a key change because the grant it named had moved there,
/// the one refusal a fresh read can settle.
fn grant_moved(failure: &MachineFailure<RpcError>) -> bool {
    failure.error.details.get(GRANT_MOVED).is_some()
}

/// The key `code` names in full, and its kind, as the Members hold it.
fn held_key(members: &[Member], code: DeviceCode) -> Result<(SigningPublicKey, GrantKind), Error> {
    let mut held = members
        .iter()
        .filter_map(|member| member.grant(code))
        .map(|held| (held.grant.key, held.grant.kind));
    let Some(first) = held.next() else {
        return Err(Error::not_found(format!(
            "No server holds a CI or agent key {code}. Nothing changed."
        ))
        .hint(Hint::Next("ployz key ls".to_owned())));
    };
    if held.any(|other| other != first) {
        return Err(Error::conflict(format!(
            "Code {code} names more than one key on your servers. Nothing changed."
        )));
    }
    Ok(first)
}

/// One trust per grant the Members hold, each naming the grant it replaces, for every
/// Member that doesn't already hold `wanted`.
fn edits(
    kind: GrantKind,
    key: SigningPublicKey,
    wanted: &Wanted,
    held: &[(&Member, Option<&Grant>)],
) -> Vec<KeyChange> {
    let mut by_read: BTreeMap<Option<u64>, (Option<Timestamp>, Vec<_>)> = BTreeMap::new();
    for (member, grant) in held {
        if grant.is_some_and(|grant| holds_exactly(grant, wanted)) {
            continue;
        }
        let read = grant.map(|grant| grant.issued_at);
        by_read
            .entry(read.map(Timestamp::as_millis))
            .or_insert_with(|| (read, Vec::new()))
            .1
            .push(member.key);
    }
    by_read
        .into_values()
        .map(|(read, members)| KeyChange::Trust {
            key: new_key(kind, key, wanted),
            members,
            prior: read.map(|issued_at| Prior::Edit { issued_at }),
        })
        .collect()
}

fn holds_exactly(grant: &Grant, wanted: &Wanted) -> bool {
    Contents::of(grant) == Contents::wanted(wanted)
}

/// What a grant gives, apart from when it was issued.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(super) struct Contents {
    scope: KeyScope,
    volumes: Vec<GrantVolume>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<KeyName>,
}

impl Contents {
    pub(super) fn of(grant: &Grant) -> Self {
        Self {
            scope: grant.scope.clone(),
            volumes: grant.volumes.clone(),
            name: grant.name.clone(),
        }
    }

    fn wanted(wanted: &Wanted) -> Self {
        Self {
            scope: wanted.scope.clone(),
            volumes: wanted.volumes.clone(),
            name: wanted.name.clone(),
        }
    }

    /// One line for each place, each Volume and the name.
    fn lines(&self) -> Vec<String> {
        let mut lines = match &self.scope.places {
            KeyPlaces::Unscoped => vec![UNSCOPED.to_owned()],
            KeyPlaces::Only(places) => places
                .iter()
                .map(|place| match &place.service {
                    Some(service) => {
                        format!("deploys service {} in {}", service.name, place.namespace)
                    }
                    None => format!("deploys to {}", place.namespace),
                })
                .collect(),
        };
        lines.extend(
            self.volumes
                .iter()
                .map(|volume| format!("mounts volume {}", volume.name)),
        );
        lines.push(match &self.name {
            Some(name) => format!("named {name}"),
            None => "no name".to_owned(),
        });
        lines
    }
}

/// One grant as some Members hold it before a change; `None` where they hold none.
#[derive(Serialize)]
struct Held {
    grant: Option<Contents>,
    machines: Vec<MachineId>,
}

fn before(held: &[(&Member, Option<&Grant>)]) -> Vec<Held> {
    let mut groups: Vec<Held> = Vec::new();
    for (member, grant) in held {
        let grant = grant.map(Contents::of);
        match groups.iter_mut().find(|group| group.grant == grant) {
            Some(group) => group.machines.push(member.key.id),
            None => groups.push(Held {
                grant,
                machines: vec![member.key.id],
            }),
        }
    }
    groups
}

/// Print what the key holds now on each Member and what it becomes, before anything is
/// signed, so a dropped Volume or name is never silent.
fn show_change(code: DeviceCode, before: &[Held], after: &Contents, roster: &Roster) {
    for held in before {
        let servers = held
            .machines
            .iter()
            .map(|machine_id| roster.reach.name(machine_id))
            .collect::<Vec<_>>()
            .join(", ");
        match &held.grant {
            Some(grant) => {
                ui::note(format_args!("Key {code} now, on {servers}:"));
                for line in grant.lines() {
                    ui::note(format_args!("  {line}"));
                }
            }
            None => ui::note(format_args!("{servers} doesn't hold key {code}.")),
        }
    }
    ui::note("It becomes:");
    for line in after.lines() {
        ui::note(format_args!("  {line}"));
    }
}

/// Whether a scope change may go out without asking.
#[derive(Debug, Eq, PartialEq)]
enum Consent {
    Silent,
    Ask(Ask),
}

/// Why a scope change needs a person.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ask {
    /// A Member didn't answer, so what it holds is unknown.
    Unanswered,
    /// A Member holds none of the key, or less than the change gives.
    Widens,
    /// The flags leave out a Volume or the name a Member's grant holds.
    Drops,
}

impl Ask {
    /// The refusal, naming why nothing asked, or, under `--yes`, that the yes must be typed.
    fn refusal(self, code: DeviceCode, unasked: Option<crate::ui::Unasked>) -> Error {
        let yes = match unasked {
            Some(unasked) => format!("needs your yes, and {unasked}"),
            None => "needs your yes at the prompt".to_owned(),
        };
        let why = match self {
            Self::Unanswered => {
                format!("A server didn't answer, so changing key {code} {yes}.")
            }
            Self::Widens => format!("This change widens key {code}, so it {yes}."),
            Self::Drops => format!(
                "This change drops a volume or the name key {code} holds, so it {yes}. To keep them, name them again with --volume and --name."
            ),
        };
        Error::coded(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "{why} --yes only skips the ask for a change that only narrows. Nothing changed."
            ),
        )
    }
}

/// A change goes out without asking only when every Member answered and `after` sits
/// inside the grant each holds and keeps its Volumes and name. Anything else asks, and
/// `--yes` refuses rather than change a key unread.
///
/// # Errors
/// Returns `confirmation_required` when the change would ask and `yes` is set.
fn consent(
    code: DeviceCode,
    held: &[Option<&Grant>],
    complete: bool,
    after: &Contents,
    yes: bool,
) -> Result<Consent, Error> {
    let ask = if !complete {
        Some(Ask::Unanswered)
    } else if held
        .iter()
        .any(|grant| grant.is_none_or(|grant| !inside(&after.scope, &after.volumes, grant)))
    {
        Some(Ask::Widens)
    } else if held.iter().flatten().any(|grant| drops(grant, after)) {
        Some(Ask::Drops)
    } else {
        None
    };
    match (ask, yes) {
        (None, _) => Ok(Consent::Silent),
        (Some(ask), true) => Err(ask.refusal(code, None)),
        (Some(ask), false) => Ok(Consent::Ask(ask)),
    }
}

/// Whether `after` leaves out a Volume or the name `grant` holds.
fn drops(grant: &Grant, after: &Contents) -> bool {
    grant
        .volumes
        .iter()
        .any(|volume| !after.volumes.contains(volume))
        || (grant.name.is_some() && grant.name != after.name)
}

/// Whether `scope` and `volumes` ask for nothing `grant` doesn't already give.
fn inside(scope: &KeyScope, volumes: &[GrantVolume], grant: &Grant) -> bool {
    let places = match (&scope.places, &grant.scope.places) {
        (KeyPlaces::Only(wanted), KeyPlaces::Only(held)) => wanted
            .iter()
            .all(|place| held.iter().any(|held| place_inside(place, held))),
        _ => false,
    };
    places
        && scope.caps.within(grant.scope.caps)
        && volumes.iter().all(|volume| grant.volumes.contains(volume))
}

fn place_inside(place: &KeyPlace, held: &KeyPlace) -> bool {
    place.environment == held.environment
        && place.namespace == held.namespace
        && (held.service.is_none() || held.service == place.service)
}

/// A scope change's result: the grants before, the grant after, and what each Member did.
#[derive(Serialize)]
struct Scoped {
    key: DeviceCode,
    before: Vec<Held>,
    after: Contents,
    servers: Vec<Answer>,
}

fn scoped(
    key: DeviceCode,
    before: Vec<Held>,
    after: Contents,
    settled: &BTreeMap<MachineId, (String, DeviceSet)>,
) -> Scoped {
    let servers = settled
        .iter()
        .map(|(machine_id, (server, outcome))| Answer {
            machine_id: *machine_id,
            server: server.clone(),
            outcome: *outcome,
        })
        .collect();
    Scoped {
        key,
        before,
        after,
        servers,
    }
}

fn finish_scope(scoped: &Scoped, gaps: &Gaps, out: ui::Answer) -> Result<ui::Done, Error> {
    if scoped.servers.is_empty() && gaps.is_complete() {
        return out
            .done(
                scoped,
                format_args!(
                    "Key {} already holds that scope on every server.",
                    scoped.key
                ),
            )
            .map_err(Into::into);
    }
    out.fanout("scope", scoped, gaps, || {
        ui::rows(&results(&scoped.servers));
    })
    .map_err(Into::into)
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
            "No CI or agent keys. Make one with ployz key add --ci --env ENV.",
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

/// A new key and the one time its secret is shown.
#[derive(Serialize)]
pub(super) struct Made {
    pub(super) code: DeviceCode,
    kind: GrantKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<KeyName>,
    pub(super) ployz_key: String,
    pub(super) servers: Vec<Answer>,
    #[serde(skip)]
    environments: Vec<uuid::Uuid>,
    /// The ID of the CI key's Cloud token; none for an agent key, or off Cloud.
    #[serde(skip_serializing_if = "Option::is_none")]
    cloud_token: Option<String>,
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

/// Stop trusting a CI or agent key on every Member, by its full key. A code that names a
/// Device or passkey is refused: `ployz device rm` removes those. Each Member refuses
/// the removal itself where the key is a Device.
pub(crate) fn remove(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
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
        let (removed, gaps) = remove_everywhere(&client, &reach, key, &Removal::Grant).await;
        if gaps.is_complete() {
            // A rotation that stopped short of removing this key waits on nothing more.
            rotate::forget(&config_path(leaf)?, code)?;
        }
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

/// What a removal of a CI or agent key asks of each Member.
pub(super) enum Removal {
    /// Remove it wherever it isn't a Device.
    Grant,
    /// Retire a rotated key, on each Member only while both grants are as the rotation
    /// read them there. A Member with no entry is left as it is.
    Rotated(BTreeMap<MachineId, Retired>),
}

/// Remove `key` for good on every Member `reach` covers, as `removal` asks. A Member too
/// old to refuse a Device's key is left out.
pub(super) async fn remove_everywhere(
    client: &Client,
    reach: &Reach,
    key: SigningPublicKey,
    removal: &Removal,
) -> (Vec<(MachineId, DeviceSet)>, Gaps) {
    let (answers, gaps) = reach
        .fan_out(|machine_id| {
            let retired = match removal {
                Removal::Grant => Some(None),
                Removal::Rotated(read) => read.get(&machine_id).copied().map(Some),
            };
            remove_on(client.clone(), machine_id, key, retired)
        })
        .await;
    (answers, reach.named(gaps))
}

async fn remove_on(
    client: Client,
    machine_id: MachineId,
    key: SigningPublicKey,
    retired: Option<Option<Retired>>,
) -> Result<Option<DeviceSet>, RpcError> {
    let Some(retired) = retired else {
        return Ok(None);
    };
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
            SetDeviceRequest::RemoveGrant { key, retired },
            Call::once().to(&target),
        )
        .await
        .map_err(crate::connect::rpc_error)
        .map(Some)
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
