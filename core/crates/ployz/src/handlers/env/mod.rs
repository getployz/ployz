//! `ployz env`: Environments in the Config Store. `new` makes one Empty or as a Copy
//! of another, staged; `ls`, `default` and `rm` manage them, and `rm` is the one
//! teardown path. Each stands alone: `sync` brings another Environment's changes
//! into one when someone asks.

pub(super) mod pr;
pub(super) mod sync;

use clap::{ArgMatches, Command};
use ployz_core::{Region, RpcErrorCode};
use ployz_store::{
    AskOrAllow, AskSetting, CancelRemoval, Change, CreateEnvironment, DiffQuery, EnvironmentAsks,
    EnvironmentId, EnvironmentListing, EnvironmentName, EnvironmentRemoval, EnvironmentSummary,
    EnvironmentsQuery, EnvironmentsView, SetDefaultEnvironment, SetEnvironmentAsks, SettingPath,
};
use serde_json::json;

use super::config::expect;
use super::deploy;
use super::shared::confirm::confirm;
use super::store::{self, mint, named_environment, project, project_arg, store};
use super::teardown::{self, Inventory, Removed, inventory};
use super::{Error, leaf_matches, required};
use crate::cli::{base, positional, repeated, switch, value};
use crate::ui::Tree;

pub(super) fn group(command: Command) -> Command {
    command.about("Manage Environments")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Create an Environment: a copy of another, or empty")
        .long_about(
            "Create an Environment. With --from, it's a copy of that Environment: its \
             Services, Volumes, Configs, settings and plain variables arrive as staged \
             changes to review and deploy. Secrets arrive Not set, and each copy runs its \
             own Services with empty Volumes. Without --from, it starts empty. Example: \
             ployz env new staging --from production",
        )
        .arg(positional("name", true).help("The new Environment's name, unique in the Project"))
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("Copy this Environment of the Project [default: start empty]"),
        )
}

pub(super) fn ls_command(command: Command) -> Command {
    command
        .about("List the Project's Environments")
        .arg(project_arg())
}

pub(super) fn default_command(command: Command) -> Command {
    command
        .about("Make an Environment the Project's Default Environment")
        .arg(positional("name", true).help("The Environment to make the Default"))
        .arg(project_arg())
}

pub(super) fn asks_command(command: Command) -> Command {
    command
        .about("Show or change what an agent's deploys ask a person first")
        .long_about(
            "Show or change an Environment's two settings for agents. Agent deploys: \
             every deploy an agent makes asks a person first, or runs. Destructive \
             deploys: an agent's deploy that removes a Service or deletes Volume data asks \
             a person first, or runs. Your own deploys and CI keys never ask. A setting \
             the Environment doesn't set follows the Organization's; organization sets it \
             back to that. Example: ployz env asks staging --agent-deploys allow",
        )
        .arg(
            positional("name", false)
                .help("The Environment [default: the Project's Default Environment]"),
        )
        .arg(project_arg())
        .arg(ask_or_allow("agent-deploys").help("Whether an agent's deploys ask a person first"))
        .arg(
            ask_or_allow("destructive-deploys")
                .help("Whether an agent's deploys that destroy something ask a person first"),
        )
}

fn ask_or_allow(id: &'static str) -> clap::Arg {
    value(id, None)
        .value_name("ask|allow|organization")
        .value_parser(["ask", "allow", "organization"])
}

pub(super) fn region_command(command: Command) -> Command {
    store::scoped(
        command
            .about(
                "Set the region an Environment's Services run in: the value of a Server's region label",
            )
            .override_usage("ployz env region [OPTIONS] <REGION>"),
    )
    .arg(
        positional("region", true)
            .help("Run its Services on the Servers in this region, for example fsn or default"),
    )
    .arg(expect())
}

pub(super) fn rm_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Remove an Environment: from the Servers first, then from Ployz",
        )
        .long_about(
            "Remove an Environment. If anything of it ran, a removal Deployment \
                         takes it off the Servers first, deleting its deployed Volumes; then \
                         it waits in Trash, where ployz env restore brings it back, until \
                         its configuration and history go for good. It lists what goes and \
                         asks first; without a terminal, pass --yes.",
        )
        .arg(positional("name", true).help("The Environment to remove"))
        .arg(project_arg())
        .arg(crate::cli::yes("Remove without asking"))
        .arg(crate::cli::reviewed_version()),
    )
}

pub(super) fn restore_command(command: Command) -> Command {
    command
        .about("Restore an Environment from Trash")
        .long_about(
            "Restore an Environment someone removed, while it is in Trash. Its \
             configuration and history come back; deploy it to run its Services again.",
        )
        .arg(positional("name", true).help("The Environment to restore"))
        .arg(project_arg())
}

pub(super) fn sync_command(command: Command) -> Command {
    store::scoped(
        command
            .about("Bring another Environment's changes into this one")
            .long_about(
                "List what another Environment of the Project (--from) changed compared with \
                 this one, ask once, then stage those changes here. Nothing is removed or \
                 deployed. Sizing, domains, generated addresses, the Git branch and Volume \
                 data stay each Environment's own. A secret comes by name, Not set unless \
                 --value gives it one. A change that moved since the list stays out and is \
                 listed. Example: ployz env sync --from \
                 fix-api --env production --skip api.env.DEBUG",
            ),
    )
    .arg(
        value("from", None)
            .value_name("ENV")
            .required(true)
            .help("The Environment whose changes come in"),
    )
    .arg(repeated("only").value_name("ROW").help(
        "Sync only this change (web.image), or every change under a prefix (web, web.env); repeatable",
    ))
    .arg(
        repeated("skip")
            .value_name("ROW")
            .help("Leave out this change, or every change under a prefix; repeatable"),
    )
    .arg(repeated("value").value_name("ROW").help(
        "Give a new secret its value, read as one line of stdin per --value, in order; repeatable",
    ))
    .arg(switch("plan", None).help("List the changes; sync nothing"))
    .arg(
        switch("yes", Some('y'))
            .conflicts_with("plan")
            .help("Sync without asking"),
    )
}

pub(super) fn shutdown_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Take an Environment off the Servers, keeping its configuration",
        )
        .long_about(
            "Take an Environment, such as a PR Environment, off the Servers: a removal \
                 Deployment stops its Services and deletes its deployed Volumes, once you \
                 say yes. Its configuration and history stay, and pushes \
                 leave it off; `ployz deploy --env NAME` turns it back on.",
        )
        .arg(positional("name", true).help("The Environment to take off the Servers"))
        .arg(project_arg())
        .arg(crate::cli::yes("Delete its Volumes' data without asking"))
        .arg(crate::cli::reviewed_version()),
    )
}

pub(super) fn pr_command(command: Command) -> Command {
    command
        .about("Show or change what a repository's previews copy, where they run and how many")
        .long_about(
            "Show the Project's PR plans, or change one. A pull request's preview is a copy \
                     of the start-from Environment with empty data, running the pull \
                     request's commit. While previews are on, changing what they copy or \
                     where they run signs their rule again with this device's key. Turn \
                     previews on with ployz preview on.",
        )
        .arg(
            positional("repository", false)
                .help("The repository, like acme/app [default: the Project's only one]"),
        )
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("The Environment its previews copy"),
        )
        .arg(super::preview::servers_arg())
        .arg(super::preview::limit_arg())
        .arg(crate::cli::yes("Sign without asking"))
}

pub(super) fn new(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let name = EnvironmentName::parse(required(matches, "name")?)?;
    let from = matches
        .get_one::<String>("from")
        .map(|from| EnvironmentName::parse(from.as_str()))
        .transpose()?;
    let store = store(root)?;
    let create = CreateEnvironment {
        id: EnvironmentId::parse(mint())?,
        project: project(matches)?,
        name,
        region: from
            .is_none()
            .then(|| store.new_environment_region())
            .flatten(),
        from,
    };
    let created = store.write(&create)?;
    let environment = &created.environment;
    let Some(from) = &created.copied_from else {
        return out
            .reply(&created, || {
                crate::ui::stream(format_args!(
                    "Created Environment {} in Project {}.",
                    environment.name, environment.project
                ));
            })
            .map_err(Into::into);
    };
    let next = (!created.staged.is_empty()).then(|| {
        let ship = sync::ship(&store, ployz_store::EnvironmentRef::of(environment));
        store::next(matches, &[ship, "--env", environment.name.as_str()])
    });
    let followed = crate::ui::Next::new(&created, next);
    out.reply(&followed, || {
        crate::ui::stream(format_args!(
            "Created Environment {} in Project {}, a copy of {from}.",
            environment.name, environment.project
        ));
        if created.staged.is_empty() {
            crate::ui::stream(format_args!("{from} has nothing to copy."));
        } else {
            crate::ui::stream(format_args!(
                "Staged, not deployed: {}. It runs its own copies, with empty Volumes.",
                crate::handlers::joined(&created.staged)
            ));
        }
        if let Some(note) =
            sync::not_set_note(&environment.project, &environment.name, &created.not_set)
        {
            crate::ui::stream(crate::ui::escaped(&note));
        }
        followed.say();
    })
    .map_err(Into::into)
}

pub(super) fn ls(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let listed = store(root)?.read(&EnvironmentsQuery {
        project: project(matches)?,
    })?;
    out.list(&listed, &environments(&listed))
        .map_err(Into::into)
}

pub(super) fn default(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (_, environment) = named_environment(matches, "name")?;
    let set = SetDefaultEnvironment { environment };
    let listed = store(root)?.write(&set)?;
    out.list(&listed, &environments(&listed))
        .map_err(Into::into)
}

pub(super) fn restore(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (name, at) = named_environment(matches, "name")?;
    let store = store(root)?;
    let project = match at.project {
        Some(project) => project,
        None => {
            store
                .read(&EnvironmentsQuery { project: None })?
                .project
                .name
        }
    };
    let restored = store.write(&CancelRemoval {
        project,
        environment: Some(name.clone()),
    })?;
    out.done(
        &restored,
        format_args!(
            "Restored {}/{name}. Deploy it to run its Services again.",
            restored.project
        ),
    )
    .map_err(Into::into)
}

pub(super) fn asks(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let environment = match matches.get_one::<String>("name") {
        Some(_) => named_environment(matches, "name")?.1,
        None => store::environment(matches)?,
    };
    let setting = |id: &str| {
        matches
            .get_one::<String>(id)
            .map(|value| match value.as_str() {
                "allow" => AskSetting::Allow,
                "organization" => AskSetting::Organization,
                _ => AskSetting::Ask,
            })
    };
    let agent_deploys = setting("agent-deploys");
    let destructive_deploys = setting("destructive-deploys");
    let store = store(root)?;
    let changed = agent_deploys.is_some() || destructive_deploys.is_some();
    let (listed, chosen) = if changed {
        let set = SetEnvironmentAsks {
            environment,
            agent_deploys,
            destructive_deploys,
        };
        let written = store.write(&set)?;
        (written.view, Chosen::Id(written.environment))
    } else {
        let listed = store.read(&EnvironmentsQuery {
            project: environment.project.clone(),
        })?;
        let chosen = environment
            .environment
            .map_or(Chosen::Default, Chosen::Name);
        (listed, chosen)
    };
    let found = listed
        .environments
        .iter()
        .find(|listing| chosen.is(listing))
        .ok_or_else(|| Error::usage("No such Environment in the Project."))?;
    let organization = store.organization_asks()?;
    let answer = json!({
        "project": listed.project.name,
        "environment": found.name,
        "asks": found.asks,
        "organization": organization,
    });
    let record = crate::ui::Fields::new()
        .field(
            "Environment",
            format!("{}/{}", listed.project.name, found.name),
        )
        .field(
            "Agent deploys",
            follows_word(found.asks.agent_deploys, organization.agent_deploys),
        )
        .field(
            "Destructive deploys",
            follows_word(
                found.asks.destructive_deploys,
                organization.destructive_deploys,
            ),
        );
    out.fields(&answer, &record).map_err(Into::into)
}

enum Chosen {
    Id(EnvironmentId),
    Name(EnvironmentName),
    Default,
}

impl Chosen {
    fn is(&self, listing: &EnvironmentListing) -> bool {
        match self {
            Self::Id(id) => listing.id == *id,
            Self::Name(name) => listing.name == *name,
            Self::Default => listing.default,
        }
    }
}

pub(super) const fn asks_word(setting: AskOrAllow) -> &'static str {
    match setting {
        AskOrAllow::Ask => "ask first",
        AskOrAllow::Allow => "allow",
    }
}

fn follows_word(setting: Option<AskOrAllow>, organization: AskOrAllow) -> String {
    setting.map_or_else(
        || format!("{} (organization)", asks_word(organization)),
        |setting| asks_word(setting).to_owned(),
    )
}

pub(super) fn asks_line(
    asks: EnvironmentAsks,
    organization: &super::permissions::OrganizationAsks,
) -> String {
    format!(
        "Agent deploys: {}, Destructive deploys: {}",
        follows_word(asks.agent_deploys, organization.agent_deploys),
        follows_word(asks.destructive_deploys, organization.destructive_deploys)
    )
}

pub(super) fn region(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let path = SettingPath::REGION;
    let region = matches
        .get_one::<String>("region")
        .map(String::as_str)
        .unwrap_or_default();
    let region = Region::parse(region).map_err(|_| {
        Error::usage(
            "A region is the value of a Server's region label: letters, digits, hyphens, underscores and dots, for example fsn.",
        )
    })?;
    let change = Change::Set {
        path,
        value: json!(region),
    };
    super::config::edit_or_discard(root, out, vec![change], |store, edited| {
        if edited.staged.is_empty() {
            return Ok(false);
        }
        let query = DiffQuery {
            environment: store::environment(matches)?,
        };
        Ok(store.read(&query)?.region.is_none())
    })
}

fn environments(listed: &EnvironmentsView) -> crate::ui::Table {
    use crate::ui::{Cell, Tone};
    let mut table = crate::ui::Table::new(
        ["ENVIRONMENT", "DEFAULT", "COPIED FROM", "REMOVAL"],
        format!("No Environments in {} yet.", listed.project.name),
    );
    for environment in &listed.environments {
        table.row([
            Cell::from(environment.name.to_string()),
            if environment.default {
                Cell::status("default", Tone::Good)
            } else {
                Cell::from("")
            },
            Cell::from(
                environment
                    .copied_from
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
            Cell::from(
                environment
                    .removal
                    .as_ref()
                    .map(|removal| match removal {
                        EnvironmentRemoval::Pending { because, .. } => {
                            format!("pending ({})", store::word(because))
                        }
                        EnvironmentRemoval::Deployment(removal) => {
                            format!("{} {}", removal.label(), store::word(&removal.status))
                        }
                    })
                    .unwrap_or_default(),
            ),
        ]);
    }
    table
}

/// What `env rm` removed, and the Deployments that took it off the Servers.
#[derive(serde::Serialize)]
struct Removal<'a> {
    environment: &'a EnvironmentSummary,
    #[serde(flatten)]
    removed: &'a Removed,
}

/// Remove an Environment in one path: if anything of it ran, a removal Deployment
/// takes it off the Servers (under the destructive review), then the Store deletes
/// it. A removal that didn't apply leaves the Environment, and running this again
/// retries it.
pub(super) fn rm(root: &ArgMatches, out: crate::ui::Follow) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (name, at) = named_environment(matches, "name")?;
    let store = store(root)?;
    let inventory = inventory(&store, &at)?;
    let typed = format!("{}/{name}", inventory.environment.project);
    let environment = inventory.environment.clone();
    let target = (&environment.project, Some(&name));
    let mut shown = None;
    confirm(matches, &format!("Remove Environment {typed}?"), || {
        shown = Some(teardown::Shown::of([&inventory]));
        Ok(unconfirmed(inventory, store.again()))
    })?;
    let events = deploy::open_events(matches)?;
    let (removed, out) = teardown::remove(matches, &store, target, shown.as_ref(), events, out)?;
    let done = out.reply(
        &Removal {
            environment: &environment,
            removed: &removed,
        },
        || {
            removed.say(
                &format!("Environment {typed}"),
                &format!("ployz env restore {name} --project {}", environment.project),
            );
        },
    )?;
    removed.ended(matches).map(|()| done)
}

/// Refuse an unconfirmed `env rm`, naming what goes and the exact retry; and
/// the same as a tree for the prompt.
fn unconfirmed(
    inventory: Inventory,
    retry: crate::cli::Rerun,
) -> (impl FnOnce(crate::ui::Unasked) -> Error, Tree) {
    let loss = Tree::new(
        format!(
            "Removing Environment {}/{} takes these off your Servers:",
            inventory.environment.project, inventory.environment.name
        ),
        inventory.branches(),
    );
    let refusal = move |why| {
        Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "Removing Environment {} takes every Service and Volume in it off your \
                 Servers. It needs your yes, and {why}. Nothing was removed.",
                inventory.environment.name
            ),
            json!({
                "environment": inventory.environment,
                "services": inventory.services,
                "volumes": inventory.volumes,
            }),
        )
        .hint(retry.switch("yes"))
    };
    (refusal, loss)
}

/// What a removed `env` command or `env sync` flag says in place of clap's refusal:
/// what replaced it. Nothing for any other refusal.
pub(super) fn gone(error: &clap::Error, args: &[std::ffi::OsString]) -> Option<Error> {
    use clap::error::ErrorKind;
    if !matches!(
        error.kind(),
        ErrorKind::InvalidSubcommand | ErrorKind::UnknownArgument
    ) {
        return None;
    }
    let words: Vec<&str> = args.iter().filter_map(|arg| arg.to_str()).collect();
    let after_env = words.windows(2).find_map(|pair| match pair {
        ["env", next] => Some(*next),
        _ => None,
    })?;
    let typed = |flag: &str| {
        words
            .iter()
            .any(|word| *word == flag || word.starts_with(&format!("{flag}=")))
    };
    let said = match after_env {
        "branch" => {
            "env branch is gone: Environments stand alone. Make a copy instead: \
             ployz env new NAME --from ENV"
        }
        "copy" => {
            "env copy is gone: every Environment runs its own Services. To reach another \
             Environment's Service, set its address as a variable: ployz set web.env.KEY=VALUE"
        }
        "keep" => "env keep is gone: nothing closes an Environment for sitting idle.",
        "never-sync" => {
            "env never-sync is gone. To keep a setting yours, skip it when you sync: \
             ployz env sync --from ENV --skip web.env.KEY"
        }
        "sync" if typed("--to") => {
            "env sync --to is gone. Sync from the Environment that receives the changes: \
             ployz env sync --from ENV --env INTO"
        }
        "sync" if typed("--take") => {
            "env sync --take is gone. Bring another Environment's changes in: ployz env sync --from ENV"
        }
        "sync" if typed("--undo") => {
            "env sync --undo is gone. A Sync only stages changes, so discard what you don't \
             want: ployz discard PATH --env ENV"
        }
        "sync" if typed("--close") => {
            "env sync --close is gone. Remove an Environment you're done with: ployz env rm ENV"
        }
        "sync" if typed("--version") => {
            "env sync --version is gone. A Sync keeps out any change that moved since it \
             listed it."
        }
        _ => return None,
    };
    Some(Error::usage(said))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::environments;

    #[test]
    fn a_close_waiting_for_the_sweep_lists_as_pending() {
        let listed = serde_json::from_value(json!({
            "project": { "id": "00000000-0000-4000-8000-000000000001", "name": "shop" },
            "environments": [{
                "id": "00000000-0000-4000-8000-000000000009",
                "name": "feat3",
                "default": false,
                "copied_from": "production",
                "removal": { "kind": "pending", "because": "synced", "since": 1_760_000_000 },
                "merged": false,
                "asks": { "agent_deploys": "ask", "destructive_deploys": "ask" },
            }],
        }))
        .unwrap();
        let mut out = Vec::new();
        environments(&listed).write(&mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap().lines().nth(1),
            Some("feat3\t-\tproduction\tpending (synced)")
        );
    }
}
