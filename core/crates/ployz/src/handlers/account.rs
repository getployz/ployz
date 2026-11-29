//! `ployz token` and `ployz org`: acting in Cloud as this device's
//! sign-in or `PLOYZ_TOKEN`. None of them needs a Server.

use crate::cloud;
use crate::ui::Next;
use clap::{ArgMatches, Command, builder::PossibleValuesParser};
use serde::Serialize;

use super::{Error, config_path, leaf_matches, runtime};
use crate::cli::{Rerun, positional, switch, value};
use ployz_core::RpcErrorCode;

use crate::approval;
use crate::cloud::account::{Credential, PresetKind, ServerClears, TokenKind, TokenPreset};
use crate::cloud::login::{CredentialStore, LoginError};
use crate::ui::{self, Cell, Table, Tone};
use ployz_core::Hint;

pub(super) fn token_group(command: Command) -> Command {
    command.about("Manage Organization Tokens and signed-in devices")
}

pub(super) fn token_new_command(command: Command) -> Command {
    command
        .about("Make a token for PLOYZ_TOKEN; its secret is shown once")
        .arg(positional("name", true).help("What the token is for, e.g. ci"))
        .arg(
            value("expires-in", None)
                .value_name("DAYS")
                .value_parser(clap::value_parser!(u16).range(1..=365))
                .default_value("90")
                .help("Days until the token stops working"),
        )
        .arg(
            value("preset", None)
                .value_parser(PossibleValuesParser::new(
                    PresetKind::ALL.map(PresetKind::as_str),
                ))
                .default_value(PresetKind::Full.as_str())
                .help("What it may do: full acts as you, read only reads, deploy stages and deploys one Environment"),
        )
        .arg(
            value("env", None)
                .value_name("ENVIRONMENT")
                .required_if_eq("preset", PresetKind::Deploy.as_str())
                .help("The one Environment a deploy token may change, by name"),
        )
        .arg(
            value("project", None)
                .value_name("PROJECT")
                .help("The Project of --env, needed when several have an Environment by that name"),
        )
        .after_help("Examples:\n  ployz token new ci\n  ployz token new ci --preset deploy --env staging --project shop")
}

pub(super) fn token_list_command(command: Command) -> Command {
    command.about("List the Organization's tokens and your signed-in devices")
}

pub(super) fn token_remove_command(command: Command) -> Command {
    command
        .about("Revoke a token or sign out a device, at once")
        .arg(
            positional("id", true)
                .help("The token's name or ID, or the device's ID, from ployz token ls"),
        )
}

pub(super) fn org_group(command: Command) -> Command {
    command.about("List, make or switch Organizations")
}

pub(super) fn org_new_command(command: Command) -> Command {
    command
        .about("Make an Organization you own; this device moves to it")
        .long_about(
            "Make an Organization you own. Its slug comes from --slug, else the name; \
             when another Organization has it, Cloud adds a suffix and prints the slug it picked. \
             This device then acts in the new Organization. Your other sign-ins stay where they are.",
        )
        .arg(positional("name", true).help("Its name, up to 64 characters"))
        .arg(
            value("slug", None)
                .value_name("SLUG")
                .help("Its slug, from which its dashboard URL is made; defaults to the name"),
        )
        .after_help("Examples:\n  ployz org new \"Acme Corp\"\n  ployz org new \"Acme Corp\" --slug acme")
}

pub(super) fn org_list_command(command: Command) -> Command {
    command.about("List the Organizations you can act in")
}

pub(super) fn org_use_command(command: Command) -> Command {
    command
        .about("Act in another of your Organizations from this device")
        .arg(positional("organization", true).help("Organization, from ployz org ls"))
}

pub(super) fn org_build_order_command(command: Command) -> Command {
    command
                .about("Show or set which Builders build Git Services, in turn")
                .long_about("Show or set the Organization's Build Order: which Builders a Git Service's build tries, in turn, after its Preferred Builder (SERVICE.preferredBuilder). A change applies to the next build. auto tries GitHub first, skipping it at once where the repository has no ployz-build.yml workflow.")
                .arg(positional("order", false).value_parser(PossibleValuesParser::new(
                    std::iter::once("auto").chain(ployz_store::BuildOrder::ALL.map(ployz_store::BuildOrder::as_str)),
                )).help("The Build Order to set; without it, shows the current one"))
                .arg(crate::cli::approval())
}

pub(super) fn org_leave_command(command: Command) -> Command {
    command
        .about("Leave the Organization you act in; this device moves to another of yours")
        .long_about(
            "Leave the Organization you act in. Its last owner cannot leave. A signed-in \
                     device moves to another of your Organizations. Asks first; --yes skips that.",
        )
        .after_help("Examples:\n  ployz org leave\n  ployz org leave --yes")
        .arg(switch("yes", Some('y')).help("Leave without asking"))
}

pub(super) fn org_remove_command(command: Command) -> Command {
    command
        .about("Delete the Organization you act in, once it has no Project")
        .long_about(
            "Delete the Organization you act in. Remove its Projects first \
                     (ployz project rm). Every Server is unpaired: Cloud's key and every \
                     device key are cleared on it. A Server that doesn't confirm keeps the \
                     Organization, disabled, until the same command confirms it. Type its \
                     slug with --confirm. A human approves it in Ployz Cloud first.",
        )
        .arg(positional("organization", true).help("Organization, from ployz org ls"))
        .arg(
            value("confirm", None)
                .value_name("ORGANIZATION")
                .help("The Organization's slug, typed to confirm its removal"),
        )
        .arg(crate::cli::approval())
}

/// Run `work` with `PLOYZ_TOKEN` or this device's sign-in.
pub(super) fn in_cloud<T>(
    root: &ArgMatches,
    work: impl AsyncFnOnce(&CredentialStore, &Credential) -> Result<T, LoginError>,
) -> Result<T, Error> {
    let store = CredentialStore::beside(&config_path(leaf_matches(root))?);
    runtime()?.block_on(async {
        let credential = cloud::account::from_env(&store).await?;
        Ok(work(&store, &credential).await?)
    })
}

pub(super) fn token_new(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let name = matches.get_one::<String>("name").expect("name is required");
    let days = *matches
        .get_one::<u16>("expires-in")
        .expect("expires-in has a default");
    let kind = matches
        .get_one::<String>("preset")
        .map_or(Ok(PresetKind::Full), |name| name.parse())
        .map_err(|()| Error::usage("unknown --preset"))?;
    let preset = TokenPreset::of(
        kind,
        matches.get_one::<String>("env").cloned(),
        matches.get_one::<String>("project").cloned(),
    )
    .ok_or_else(|| Error::usage("only --preset deploy takes --env and --project"))?;
    let token = in_cloud(root, async |_, credential| {
        cloud::account::new_token(credential, name, TokenKind::Cli, &preset, days).await
    })?;
    ui::finish(&serde_json::json!({ "token": token }), || {
        ui::note(format_args!(
            "Made token {} ({}) in Organization {}, expiring {}. Its secret is shown only now; set it as PLOYZ_TOKEN:",
            token.name.escape_debug(),
            token.scope,
            token.organization,
            token.expires_at
        ));
        ui::stream(&token.secret);
    })
}

pub(super) fn token_list(root: &ArgMatches) -> Result<(), Error> {
    let listed = in_cloud(root, async |_, credential| {
        cloud::account::credentials(credential).await
    })?;
    let mut table = Table::new(
        ["KIND", "ID", "NAME", "OWNER", "SCOPE", "EXPIRES", "STATE"],
        "No tokens or signed-in devices.",
    );
    let current = |current| {
        if current {
            Cell::status("current", Tone::Good)
        } else {
            Cell::from("")
        }
    };
    for token in &listed.tokens {
        table.row([
            Cell::from(token.kind.as_str()),
            Cell::from(&token.id),
            Cell::from(token.name.escape_debug().to_string()),
            Cell::from(match &token.owner {
                Some(owner) if owner.you => "you".to_owned(),
                Some(owner) if owner.name.is_empty() => owner.email.escape_debug().to_string(),
                Some(owner) => owner.name.escape_debug().to_string(),
                None => String::new(),
            }),
            Cell::from(&token.scope),
            Cell::from(token.expires_at.to_string()),
            if token.expired {
                Cell::status("expired", Tone::Bad)
            } else {
                current(token.current)
            },
        ]);
    }
    for device in &listed.devices {
        table.row([
            Cell::from("device"),
            Cell::from(&device.id),
            Cell::from(format!(
                "ployz login {}",
                device.created_at.get(..10).unwrap_or(&device.created_at)
            )),
            Cell::from("you"),
            Cell::from("Full as you"),
            Cell::from(device.expires_at.to_string()),
            current(device.current),
        ]);
    }
    for revoking in &listed.revoking {
        table.row([
            Cell::from(super::store::word(&revoking.kind)),
            Cell::from(&revoking.id),
            Cell::from(""),
            Cell::from(""),
            Cell::from(""),
            Cell::from(""),
            Cell::status(
                format!(
                    "revoked; not yet cleared on {}",
                    super::joined(&revoking.unconfirmed)
                ),
                Tone::Change,
            ),
        ]);
    }
    ui::list(&listed, &table)
}

pub(super) fn token_remove(root: &ArgMatches) -> Result<(), Error> {
    let target = leaf_matches(root)
        .get_one::<String>("id")
        .expect("id is required");
    let (removed, servers) = in_cloud(root, async |_, credential| {
        let id = cloud::account::credential_id(credential, target).await?;
        cloud::account::remove_token(credential, &id).await
    })?;
    let next = retry_clears(&servers, || Rerun::again(root).set("id", &removed.id));
    let line = next.as_ref().map(Rerun::line);
    let report = TokenRemoved {
        removed: &removed,
        servers: &servers,
        next: line.as_deref(),
    };
    ui::finish(&report, || {
        match removed.kind {
            cloud::account::CredentialKind::Device => {
                ui::stream(format_args!("Signed out device {}.", removed.id));
            }
            cloud::account::CredentialKind::Token => {
                ui::stream(format_args!("Revoked token {}.", removed.id));
            }
        }
        say_clears(&servers, next.as_ref());
    })?;
    unconfirmed(&servers)
}

/// Exit 3 while a Server hasn't confirmed its Clear: the result printed is partial.
pub(super) fn unconfirmed(servers: &ServerClears) -> Result<(), Error> {
    if servers.unconfirmed.is_empty() {
        Ok(())
    } else {
        Err(Error::partial())
    }
}

#[derive(Serialize)]
struct TokenRemoved<'a> {
    removed: &'a cloud::account::Removed,
    servers: &'a ServerClears,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'a str>,
}

/// `retry` while a Server hasn't confirmed clearing a credential's key.
pub(super) fn retry_clears(servers: &ServerClears, retry: impl FnOnce() -> Rerun) -> Option<Rerun> {
    (!servers.unconfirmed.is_empty()).then(retry)
}

pub(super) fn say_clears(servers: &ServerClears, retry: Option<&Rerun>) {
    if !servers.confirmed.is_empty() {
        ui::note(format_args!(
            "Cleared its key on {} Server(s).",
            servers.confirmed.len()
        ));
    }
    if let Some(retry) = retry {
        ui::warn(format!(
            "{} did not confirm; Cloud already refuses it.",
            super::joined(&servers.unconfirmed)
        ));
        ui::hint(&retry.clone().into());
    }
}

pub(super) fn org_list(root: &ArgMatches) -> Result<(), Error> {
    let organizations = in_cloud(root, async |_, credential| {
        cloud::account::organizations(credential).await
    })?;
    let mut table = Table::new(["ORGANIZATION", "NAME", "CURRENT"], "No Organizations yet.");
    for organization in &organizations {
        table.row([
            Cell::from(organization.slug.to_string()),
            Cell::from(organization.name.to_string()),
            if organization.current {
                Cell::status("current", Tone::Good)
            } else {
                Cell::from("")
            },
        ]);
    }
    ui::list(
        &serde_json::json!({ "organizations": organizations }),
        &table,
    )
}

pub(super) fn org_build_order(root: &ArgMatches) -> Result<(), Error> {
    let order = leaf_matches(root).get_one::<String>("order");
    let store = super::store::store(root)?;
    let view = match order {
        None => store.read(&ployz_store::BuildOrderQuery {})?,
        Some(order) => {
            let build_order = ployz_store::BuildOrder::named(order);
            store.write(&ployz_store::SetBuildOrder { build_order })?
        }
    };
    let builders = view
        .builders
        .iter()
        .map(|builder| match builder {
            ployz_store::Builder::Github => "GitHub",
            ployz_store::Builder::Servers => "your servers",
        })
        .collect::<Vec<_>>()
        .join(", then ");
    let mut json = serde_json::to_value(&view).expect("a Build Order is JSON");
    if let (Some(_), Some(fields)) = (order, json.as_object_mut()) {
        fields.insert("immediate".to_owned(), serde_json::json!(true));
    }
    crate::ui::finish(&json, || match (order, view.build_order) {
        (Some(_), _) => ui::stream(format_args!(
            "Builds try {builders} from the next build on."
        )),
        (None, None) => ui::stream(format_args!("Auto: builds try {builders}.")),
        (None, Some(_)) => ui::stream(format_args!("Builds try {builders}.")),
    })
}

pub(super) fn org_use(root: &ArgMatches) -> Result<(), Error> {
    let slug = leaf_matches(root)
        .get_one::<String>("organization")
        .expect("organization is required");
    let organization = in_cloud(root, async |store, credential| {
        cloud::account::use_organization(store, credential, cloud::account::Target::Slug(slug))
            .await
    })?;
    crate::ui::finish(&serde_json::json!({ "organization": organization }), || {
        crate::ui::stream(format_args!(
            "This device now acts in Organization {}.",
            organization.slug
        ))
    })
}

pub(super) fn org_new(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let name = matches.get_one::<String>("name").expect("name is required");
    let slug = matches.get_one::<String>("slug").map(String::as_str);
    let store = CredentialStore::beside(&config_path(matches)?);
    let organization = runtime()?.block_on(async {
        let credential = cloud::account::from_env(&store).await?;
        cloud::account::new_organization(&store, &credential, name, slug)
            .await
            .map_err(|error| {
                // Connected, so the request may have landed and only the reply was lost
                // or unreadable.
                let reply_lost = matches!(
                    &error,
                    LoginError::Unreachable { error: cause, .. } if !cause.is_connect()
                ) || matches!(error, LoginError::Reply(_));
                let error = Error::from(error);
                if reply_lost {
                    error
                        .context("Cloud may have made the Organization; check before retrying.")
                        .hint(Hint::Inspect("ployz org ls".to_owned()))
                } else {
                    error
                }
            })
    })?;
    crate::ui::finish(&serde_json::json!({ "organization": organization }), || {
        crate::ui::stream(format_args!(
            "Made Organization {}. This device now acts in it.",
            organization.slug
        ))
    })
}

/// Leave the Organization through Cloud's `org_leave`. Cloud refuses a device everything
/// in an Organization it left, so a signed-in device lists the others first and moves to
/// one, as `org rm` does.
pub(super) fn org_leave(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let store = CredentialStore::beside(&config_path(matches)?);
    let runtime = runtime()?;
    let credential = runtime.block_on(cloud::account::from_env(&store))?;
    let organization = runtime.block_on(cloud::account::acting_in(&credential))?;
    if !matches.get_flag("yes") {
        ui::confirm(
            &format!("Leave Organization {}?", organization.slug),
            || {
                Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    format!(
                        "Leaving Organization {} needs confirmation. Nothing changed.",
                        organization.slug
                    ),
                )
                .hint(Rerun::again(root).switch("yes"))
            },
            "Cancelled. Nothing changed.",
        )?;
    }
    let (acting, organization) = runtime.block_on(async {
        let others: Vec<cloud::account::OrganizationEntry> = match &credential {
            Credential::Device(_) => cloud::account::organizations(&credential)
                .await?
                .into_iter()
                .filter(|other| other.id != organization.id)
                .collect(),
            Credential::Token { .. } => Vec::new(),
        };
        let key = uuid::Uuid::new_v4().to_string();
        // Cloud leaves the Organization named here, not the session's active one, which a
        // browser may have moved since this device last acted.
        let input = serde_json::json!({ "organization": organization.id });
        crate::published::run_on(
            &credential,
            cloud::http::Via::Cli,
            "org_leave",
            input,
            None,
            &key,
        )
        .await
        .0?;
        let acting = move_to_first(&store, &credential, &others).await;
        Ok::<_, Error>((acting, organization.slug))
    })?;
    let value = serde_json::json!({
        "organization": organization,
        "acting": acting.as_ref().and_then(|acting| acting.as_ref().ok()),
    });
    ui::finish(&value, || {
        ui::stream(format_args!("Left Organization {organization}."));
        report_move(&acting);
    })
}

/// Where a device that stopped acting in an Organization acts now: the one it moved
/// to, or the one it could not move to and why. None when it had no other to go to.
type Moved = Option<Result<String, (String, LoginError)>>;

/// Move this device to the first of `others`, the Organizations the user still has.
async fn move_to_first(
    store: &CredentialStore,
    credential: &Credential,
    others: &[cloud::account::OrganizationEntry],
) -> Moved {
    let other = others.first()?;
    Some(
        cloud::account::use_organization(store, credential, cloud::account::Target::Listed(other))
            .await
            .map(|organization| organization.slug)
            .map_err(|error| (other.slug.clone(), error)),
    )
}

/// Say where the device acts now, or that it did not move and the command that moves it.
fn report_move(acting: &Moved) {
    match acting {
        Some(Ok(slug)) => ui::note(format_args!("This device now acts in Organization {slug}.")),
        Some(Err((slug, error))) => {
            ui::warn_cause(
                format_args!("Could not move this device to Organization {slug}"),
                error,
            );
            ui::hint(&Hint::Next(format!("ployz org use {slug}")));
        }
        None => {}
    }
}

/// Delete the Organization: Cloud refuses while it has a Project, then unpairs its
/// Servers. Not every Server confirmed: exit 3 naming the same command.
pub(super) fn org_remove(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let slug = matches
        .get_one::<String>("organization")
        .expect("organization is required");
    let retry = Rerun::again(root).set("confirm", slug);
    super::shared::confirm::confirm(matches, slug, "Organization", retry.clone(), || {
        let refusal = Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "Removing Organization {slug} deletes it with its tokens, Servers' pairing and \
                 settings; this can't be undone. No changes made."
            ),
            serde_json::json!({ "organization": slug }),
        )
        .hint(retry.clone());
        let loss = ui::Tree::new(
            format!("Removing Organization {slug} deletes, for good:"),
            vec![
                ui::Tree::leaf("its tokens and settings"),
                ui::Tree::leaf("its Servers' pairing"),
            ],
        );
        Ok((refusal, loss))
    })?;
    let store = CredentialStore::beside(&config_path(matches)?);
    let runtime = runtime()?;
    let (credential, removing, others) = runtime.block_on(async {
        let credential = cloud::account::from_env(&store).await?;
        let list = cloud::account::organizations(&credential).await?;
        let Some(removing) = list.iter().find(|organization| organization.current) else {
            return Err(match &credential {
                Credential::Device(signed_in) => {
                    LoginError::NotMember(signed_in.organization.slug.clone())
                }
                Credential::Token { .. } => LoginError::TokenRefused,
            }
            .into());
        };
        // Cloud removes by ID, which a slug rename never moves; the slug only names it here.
        if removing.slug != *slug {
            return Err(if list.iter().any(|other| other.slug == *slug) {
                Error::coded(
                    RpcErrorCode::InvalidArgument,
                    format!(
                        "This credential acts in Organization {}, not {slug}. No changes made.",
                        removing.slug
                    ),
                )
                .hint(Hint::Next(format!("ployz org use {slug}")))
            } else {
                LoginError::unknown_organization(slug).into()
            });
        }
        // A device acts in the Organization it removes; afterwards Cloud refuses it
        // everything, `org ls` included, so it moves to another of the user's first.
        let removing = removing.id.clone();
        let others: Vec<_> = match &credential {
            Credential::Device(_) => list.into_iter().filter(|other| !other.current).collect(),
            Credential::Token { .. } => Vec::new(),
        };
        Ok::<_, Error>((credential, removing, others))
    })?;
    let mut approved = None;
    let removal = approval::approved(
        &runtime,
        ployz_store::OperationVerb::Remove,
        matches.get_one::<String>("approval").cloned(),
        &retry,
        async |approval| {
            approved = approval.map(str::to_owned);
            cloud::account::remove_organization(&credential, &removing, approval).await
        },
    )?;
    let acting = if removal.removed {
        runtime.block_on(move_to_first(&store, &credential, &others))
    } else {
        None
    };
    let next = (!removal.removed).then(|| match &approved {
        Some(id) => retry.set("approval", id),
        None => retry,
    });
    let value = serde_json::json!({
            "organization": removal.organization,
            "removed": removal.removed,
            "servers": removal.servers,
        "acting": acting.as_ref().and_then(|acting| acting.as_ref().ok()),
    });
    let report = Next::new(&value, next.as_ref().map(Rerun::line));
    ui::finish(&report, || {
        if !removal.servers.confirmed.is_empty() {
            ui::note(format_args!(
                "Unpaired {} Server(s).",
                removal.servers.confirmed.len()
            ));
        }
        match &next {
            None => {
                ui::stream(format_args!(
                    "Removed Organization {}.",
                    removal.organization
                ));
                report_move(&acting);
            }
            Some(next) => {
                ui::stream(format_args!(
                    "Disabled Organization {}; it stays until its Servers confirm unpairing.",
                    removal.organization,
                ));
                ui::warn(format!(
                    "{} did not confirm unpairing.",
                    super::joined(&removal.servers.unconfirmed)
                ));
                ui::hint(&next.clone().into());
            }
        }
    })?;
    match removal.removed {
        true => Ok(()),
        false => Err(Error::partial()),
    }
}
