//! `ployz env`: Environments in the Config Store, and Branches of them. `ls`,
//! `default` and `rm` manage them; `rm` is the one teardown path. A Branch
//! copies the Services and Volumes picked (and what they use that its Parent
//! doesn't run) and uses the rest live; `sync` brings another Environment's changes
//! into one, `copy` turns a Live Node into its own copy, and `keep` keeps it after
//! syncing into its Parent.

pub(super) mod branch;
pub(super) mod pr;

use clap::{ArgMatches, Command};
use ployz_core::{Region, RpcErrorCode};
use ployz_store::{
    Change, CreateEnvironment, DiffQuery, EnvironmentId, EnvironmentName, EnvironmentRemoval,
    EnvironmentSummary, EnvironmentsQuery, EnvironmentsView, SetDefaultEnvironment,
    SetEnvironmentProtected, SettingPath,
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
    command.about("Manage Environments and Branches")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Create an empty Environment")
        .arg(positional("name", true).help("The new Environment's name, unique in the Project"))
        .arg(project_arg())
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

pub(super) fn protect_command(command: Command) -> Command {
    command
        .about(
            "Protect an Environment so it cannot be removed and only an owner or admin can change its repository or deploy branch",
        )
        .arg(positional("name", true).help("The Environment to protect"))
        .arg(switch("off", None).help("Unprotect it, so it can be removed and anyone who can stage can change its repository or deploy branch"))
        .arg(project_arg())
        .arg(crate::cli::approval().requires("off"))
}

pub(super) fn region_command(command: Command) -> Command {
    store::scoped(
        command
            .about(
                "Set the region an Environment's Services run in: the value of a Server's region label",
            )
            .override_usage("ployz env region [OPTIONS] <REGION|--clear>"),
    )
    .arg(
        positional("region", false)
            .required_unless_present("clear")
            .help("Run its Services on the Servers in this region, for example fsn"),
    )
    .arg(
        switch("clear", None)
            .conflicts_with("region")
            .help("Run its Services in any region"),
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
                         takes it off the Servers first, deleting its deployed Volumes once \
                         each is accepted by name; then its configuration and history go. \
                         Type PROJECT/ENV with --confirm, or in a terminal when it asks; \
                         elsewhere it fails with confirmation_required, naming what goes and \
                         the exact retry.",
        )
        .arg(positional("name", true).help("The Environment to remove"))
        .arg(project_arg())
        .arg(
            value("confirm", None)
                .value_name("PROJECT/ENV")
                .help("PROJECT/ENV, typed to confirm the Environment's removal"),
        )
        .arg(crate::cli::volume_acceptance())
        .arg(crate::cli::reviewed_version())
        .arg(crate::cli::approval()),
    )
}

pub(super) fn branch_command(command: Command) -> Command {
    command
        .about("Make a Branch: copies of the nodes picked; what they use stays the Parent's")
        .arg(positional("name", true).help("Branch name, unique in the Project"))
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("The Parent to branch from [default: the Project's Default Environment]"),
        )
        .arg(
            repeated("copy")
                .value_name("NODE")
                .help("A Service or Volume to copy; repeatable"),
        )
        .arg(
            repeated("live")
                .value_name("NODE")
                .help("A node the Branch must use live from its Parent; repeatable"),
        )
        .arg(switch("keep", None).help("Keep it after syncing into its Parent"))
        .arg(
            value("fix", None)
                .value_name("DEPLOYMENT")
                .help("Fix this failed Deployment of the Parent: copies what it failed to apply"),
        )
}

pub(super) fn sync_command(command: Command) -> Command {
    store::scoped(
        command
            .about("Bring another Environment's changes into this one")
            .long_about(
                "Compare another Environment of the Project (--from) with this one and \
                 bring its changes in as changes to deploy here. It lists each change, \
                 asks once, then stages them: nothing is removed, saved or deployed. \
                 Sizing, domains, generated addresses, the Git branch and Volume data \
                 stay each Environment's own. A secret moves by name: it arrives Not set \
                 unless --value gives it one. A change either side made after the list \
                 was read stays out and is listed. Example: ployz env sync --from \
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
    .arg(crate::cli::approval())
}

pub(super) fn copy_command(command: Command) -> Command {
    store::scoped(
        command.about("Make a Live Node the Branch's own copy; a Volume it mounts comes empty"),
    )
    .arg(positional("node", true).help("The Parent's Service to copy"))
    .arg(expect())
}

pub(super) fn keep_command(command: Command) -> Command {
    store::scoped(command.about("Keep the Branch after syncing into its Parent and when idle"))
        .arg(switch("off", None).help("Stop keeping it"))
}

pub(super) fn shutdown_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Take an Environment off the Servers, keeping its configuration",
        )
        .long_about(
            "Take an Environment, such as a PR Environment, off the Servers: a removal \
                 Deployment stops its Services and deletes its deployed Volumes once each is \
                 accepted by name. Its configuration, history and Branch stay, and pushes \
                 leave it off; `ployz deploy --env NAME` turns it back on.",
        )
        .arg(positional("name", true).help("The Environment to take off the Servers"))
        .arg(project_arg())
        .arg(crate::cli::volume_acceptance())
        .arg(crate::cli::reviewed_version())
        .arg(crate::cli::approval()),
    )
}

pub(super) fn pr_command(command: Command) -> Command {
    command
        .about("Show or change the Environment a repository's previews copy")
        .long_about(
            "Show the Project's PR plans, or change one. A pull request's preview is a copy \
                     of the start-from Environment with empty data, running the pull \
                     request's commit. Turn previews on and deploy them from Pull requests in \
                     Ployz Cloud.",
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
        .arg(crate::cli::approval())
}

pub(super) fn new(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let name = EnvironmentName::parse(required(matches, "name")?)?;
    let store = store(root)?;
    let create = CreateEnvironment {
        id: EnvironmentId::parse(mint())?,
        project: project(matches)?,
        name,
        region: store.new_environment_region(),
    };
    let created = store.write(&create)?;
    crate::ui::finish(&created, || {
        crate::ui::stream(format_args!(
            "Created Environment {} in Project {}.",
            created.environment.name, created.environment.project
        ));
    })
}

pub(super) fn ls(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let listed = store(root)?.read(&EnvironmentsQuery {
        project: project(matches)?,
    })?;
    crate::ui::list(&listed, &environments(&listed))
}

pub(super) fn default(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let (_, environment) = named_environment(matches, "name")?;
    let set = SetDefaultEnvironment { environment };
    let listed = store(root)?.write(&set)?;
    crate::ui::list(&listed, &environments(&listed))
}

pub(super) fn protect(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let (name, environment) = named_environment(matches, "name")?;
    let protected = !matches.get_flag("off");
    let set = SetEnvironmentProtected {
        environment,
        protected,
        seen: None,
    };
    let listed = store(root)?.write(&set)?;
    let sentence = if protected {
        format!("{name} is Protected")
    } else {
        format!("{name} is no longer Protected")
    };
    crate::ui::done(&listed, sentence)?;
    Ok(())
}

pub(super) fn region(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let path = SettingPath::REGION;
    let change = match matches.get_one::<String>("region") {
        Some(region) => {
            let region = Region::parse(region.as_str()).map_err(|_| {
                Error::usage(
                    "A region is the value of a Server's region label: letters, digits, hyphens, underscores and dots, for example fsn.",
                )
            })?;
            Change::Set {
                path,
                value: json!(region),
            }
        }
        None => Change::Unset { path },
    };
    super::config::edit_or_discard(root, vec![change], |store, edited| {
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
        [
            "ENVIRONMENT",
            "DEFAULT",
            "PROTECTED",
            "BRANCH OF",
            "REMOVAL",
        ],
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
            Cell::from(if environment.protected { "yes" } else { "" }),
            Cell::from(
                environment
                    .parent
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
pub(super) fn rm(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let (name, at) = named_environment(matches, "name")?;
    let store = store(root)?;
    let inventory = inventory(&store, &at)?;
    // Typed where it is: PROJECT/ENV.
    let typed = format!("{}/{name}", inventory.environment.project);
    // Not removed yet (queued, failed, cancelled, or its outcome unknown): this same
    // command finishes it once the removal applied, or queues it again.
    let store = store.retrying("confirm", typed.as_str());
    let environment = inventory.environment.clone();
    let target = (&environment.project, Some(&name));
    let mut shown = None;
    confirm(
        matches,
        typed.as_str(),
        "Environment",
        store.again(),
        || {
            shown = Some(teardown::Shown::of([&inventory]));
            Ok(unconfirmed(inventory, store.again()))
        },
    )?;
    let events = deploy::open_events(matches)?;
    let Some(removed) = teardown::remove(matches, &store, target, shown.as_ref(), events)? else {
        return Ok(());
    };
    crate::ui::finish(
        &Removal {
            environment: &environment,
            removed: &removed,
        },
        || removed.say(&format!("Environment {typed}")),
    )?;
    removed.ended(matches)
}

/// Refuse an unconfirmed `env rm`, naming what goes and the exact retry; and
/// the same as a tree for the prompt.
fn unconfirmed(inventory: Inventory, retry: crate::cli::Rerun) -> (Error, Tree) {
    let loss = Tree::new(
        format!(
            "Removing Environment {}/{} deletes, for good:",
            inventory.environment.project, inventory.environment.name
        ),
        inventory.branches(),
    );
    let refusal = Error::detailed(
        RpcErrorCode::ConfirmationRequired,
        format!(
            "Removing Environment {} deletes its configuration, history and every Service \
             and Volume in it; this can't be undone. No changes made.",
            inventory.environment.name
        ),
        json!({
            "environment": inventory.environment,
            "services": inventory.services,
            "volumes": inventory.volumes,
        }),
    )
    .hint(retry);
    (refusal, loss)
}

/// Nodes by name: `SERVICE`, or `volumes.VOLUME`.
fn node_names(names: &[String]) -> Result<Vec<ployz_store::NodeName>, Error> {
    Ok(names
        .iter()
        .map(|name| ployz_store::NodeName::parse(name.as_str()))
        .collect::<Result<_, _>>()?)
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
        "never-sync" => {
            "env never-sync is gone: a Sync lists every change and brings in only the ones \
             you leave ticked, so skip a setting to keep yours: ployz env sync --from ENV \
             --skip web.env.KEY"
        }
        "sync" if typed("--to") => {
            "env sync --to is gone: run the Sync from the Environment that receives the \
             changes: ployz env sync --from ENV --env INTO"
        }
        "sync" if typed("--take") => {
            "env sync --take is gone: a Branch no longer follows its Parent. Bring the \
             Parent's changes in with ployz env sync --from PARENT"
        }
        "sync" if typed("--undo") => {
            "env sync --undo is gone: a Sync only stages changes, so discard what you don't \
             want before you deploy: ployz discard PATH --env ENV"
        }
        "sync" if typed("--close") => {
            "env sync --close is gone: remove a Branch you're done with: ployz env rm ENV"
        }
        "sync" if typed("--version") => {
            "env sync --version is gone: a Sync checks each change against what it listed, \
             and keeps out any that moved since"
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
                "parent": "production",
                "removal": { "kind": "pending", "because": "synced", "since": 1_760_000_000 },
                "merged": false,
                "protected": false,
                "protections": 0,
            }],
        }))
        .unwrap();
        let mut out = Vec::new();
        environments(&listed).write(&mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap().lines().nth(1),
            Some("feat3\t-\t-\tproduction\tpending (synced)")
        );
    }
}
