//! `ployz project`: Projects in the Config Store. `rm` removes a Project through
//! the same teardown path as `env rm`, one Environment at a time.

use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_store::{
    CancelRemoval, CreateProject, EnvironmentId, EnvironmentName, EnvironmentRef, ProjectId,
    ProjectName, RenameProject,
};
use serde_json::json;

use super::shared::confirm::confirm;
use super::store::{Store, mint, store};
use super::teardown::{self, Removed, inventory};
use super::{Error, deploy, leaf_matches, required};
use crate::cli::{base, positional};
use crate::ui::{Table, Tree, Unasked};
use ployz_core::Hint;

pub(super) fn group(command: Command) -> Command {
    command.about("Manage Projects")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Create a Project with its Default Environment, production")
        .arg(positional("name", true).help("The new Project's name, unique in the Organization"))
}

pub(super) fn ls_command(command: Command) -> Command {
    command.about("List the Organization's Projects")
}

pub(super) fn rename_command(command: Command) -> Command {
    command
        .about("Rename a Project; its running Environments keep their Namespaces")
        .arg(positional("project", true).help("The Project to rename"))
        .arg(positional("name", true).help("Its new name, unique in the Organization"))
}

pub(super) fn rm_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Remove a Project: every Environment from the Servers first, then from Ployz",
        )
        .long_about(
            "Remove a Project. Each Environment that ran is taken off the Servers by \
                 a removal Deployment, Branches before their Parents and the Default \
                 Environment last, deleting their deployed Volumes; then the Project \
                 waits in Trash, where ployz project restore brings it back, until its \
                 configuration and history go for good. It lists what goes and asks \
                 first; without a terminal, pass --yes. If a removal doesn't apply, the \
                 same command finishes it.",
        )
        .arg(positional("name", true).help("The Project to remove"))
        .arg(crate::cli::yes("Remove without asking"))
        .arg(crate::cli::reviewed_version()),
    )
}

pub(super) fn restore_command(command: Command) -> Command {
    command
        .about("Restore a Project from Trash")
        .long_about(
            "Restore a Project someone removed, while it is in Trash, with every \
             Environment it had. Deploy them to run their Services again.",
        )
        .arg(positional("name", true).help("The Project to restore"))
}

pub(super) fn restore(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let project = ProjectName::parse(required(matches, "name")?)?;
    let restored = store(root)?.write(&CancelRemoval {
        project,
        environment: None,
    })?;
    out.done(
        &restored,
        format_args!(
            "Restored Project {}. Deploy its Environments to run their Services again.",
            restored.project
        ),
    )
    .map_err(Into::into)
}

pub(super) fn new(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let name = ProjectName::parse(required(matches, "name")?)?;
    let store = store(root)?;
    let create = CreateProject {
        id: ProjectId::parse(mint())?,
        name,
        default_environment: EnvironmentId::parse(mint())?,
        region: store.new_environment_region(),
    };
    let created = store.write(&create)?;
    out.reply(&created, || {
        crate::ui::stream(format_args!(
            "Created Project {} with Environment {}.",
            created.project.name, created.environment.name
        ));
    })
    .map_err(Into::into)
}

pub(super) fn ls(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let listed = store(root)?.read(&ployz_store::ProjectsQuery {})?;
    let mut table = Table::new(
        ["PROJECT", "DEFAULT ENVIRONMENT", "ENVIRONMENTS"],
        "No Projects yet.",
    );
    for project in &listed.projects {
        table.row([
            project.name.to_string(),
            project.default_environment.to_string(),
            super::joined(&project.environments),
        ]);
    }
    let done = out.list(&listed, &table)?;
    if listed.projects.is_empty() {
        crate::ui::hint(&Hint::Next("ployz project new NAME".to_owned()));
    }
    Ok(done)
}

pub(super) fn rename(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let rename = RenameProject {
        project: ProjectName::parse(required(matches, "project")?)?,
        name: ProjectName::parse(required(matches, "name")?)?,
    };
    let config = super::config_path(matches)?;
    let store = store(root)?;
    // Resolved before the write, so a failed lookup cannot strand a done rename.
    let acting = super::link::identity(&store)?.organization;
    let renamed = store.write(&rename)?;
    if renamed.name == rename.project {
        return out
            .done(
                &json!({ "project": renamed, "links": 0 }),
                format_args!(
                    "Nothing changed; Project {} already has that name.",
                    renamed.name
                ),
            )
            .map_err(Into::into);
    }
    crate::ui::stream(format_args!(
        "Renamed Project {} to {}.",
        rename.project, renamed.name
    ));
    // The rename is committed; moving this device's links is a follow-up.
    let links = super::link::rename_project(
        &config,
        acting.as_ref().map(|organization| organization.id.as_str()),
        &rename.project,
        &renamed.name,
    );
    match links {
        Ok(1) => crate::ui::stream("Moved 1 linked directory on this device to it."),
        Ok(moved @ 2..) => crate::ui::stream(format_args!(
            "Moved {moved} linked directories on this device to it."
        )),
        Ok(0) | Err(_) => {}
    }
    out.committed(
        json!({ "project": renamed, "links": links.as_ref().ok() }),
        links.map(drop),
    )
}

/// What `project rm` removed, and the Deployments that took it off the Servers.
#[derive(serde::Serialize)]
struct Removal<'a> {
    project: serde_json::Value,
    environments: &'a [EnvironmentName],
    #[serde(flatten)]
    removed: &'a Removed,
}

/// Remove a Project: each Environment of it that may still run comes off the
/// Servers first (Branches before their Parents), then the Store deletes it all.
pub(super) fn rm(root: &ArgMatches, out: crate::ui::Follow) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let name = ProjectName::parse(required(matches, "name")?)?;
    let store = store(root)?;
    let mut shown = None;
    confirm(matches, &format!("Remove Project {name}?"), || {
        unconfirmed(&store, &name).map(|(refusal, loss, listed)| {
            shown = Some(listed);
            (refusal, loss)
        })
    })?;
    let listed = store.read(&ployz_store::ProjectsQuery {})?;
    let environments = listed
        .projects
        .into_iter()
        .find(|listing| listing.name == name)
        .map(|listing| listing.environments)
        .unwrap_or_default();
    let events = deploy::open_events(matches)?;
    let (removed, out) =
        teardown::remove(matches, &store, (&name, None), shown.as_ref(), events, out)?;
    let removal = Removal {
        project: json!({ "name": name }),
        environments: &environments,
        removed: &removed,
    };
    let done = out.reply(&removal, || {
        removed.say(
            &format!(
                "Project {name} and its Environments ({})",
                super::joined(&environments)
            ),
            &format!("ployz project restore {name}"),
        );
    })?;
    removed.ended(matches).map(|()| done)
}

/// Refuse an unconfirmed `project rm`, naming every Environment with what goes
/// with it, and the exact retry; and the same as a tree for the prompt.
fn unconfirmed(
    store: &Store,
    project: &ProjectName,
) -> Result<(impl FnOnce(Unasked) -> Error, Tree, teardown::Shown), Error> {
    let listed = store.read(&ployz_store::ProjectsQuery {})?;
    let Some(listing) = listed
        .projects
        .iter()
        .find(|listing| &listing.name == project)
    else {
        return Err(Error::not_found(format!("No Project named {project}"))
            .hint(Hint::Next("ployz project ls".into())));
    };
    let environments = listing
        .environments
        .iter()
        .map(|environment| {
            let at = EnvironmentRef {
                project: Some(project.clone()),
                environment: Some(environment.clone()),
            };
            inventory(store, &at)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let retry = store.again();
    let loss = Tree::new(
        format!("Removing Project {project} takes these off your Servers:"),
        environments
            .iter()
            .map(|inventory| {
                Tree::new(inventory.environment.name.to_string(), inventory.branches())
            })
            .collect(),
    );
    let shown = teardown::Shown::of(&environments);
    let named = super::joined(&listing.environments);
    let project = project.clone();
    let refusal = move |why| {
        Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "Removing Project {project} takes every Environment in it ({named}) off your \
                 Servers, with their Services and Volumes. It needs your yes, and {why}. \
                 Nothing was removed."
            ),
            json!({ "project": project, "environments": environments }),
        )
        .hint(retry.switch("yes"))
    };
    Ok((refusal, loss, shown))
}
