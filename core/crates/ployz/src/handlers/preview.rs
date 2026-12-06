//! `ployz preview`: a repository's pull requests and their previews. Each command sends
//! the Store command the dashboard sends. Turning previews on or off signs the preview
//! rule with this device's key, which the Servers check as they check a passkey's.

use std::collections::BTreeMap;
use std::num::NonZeroU8;

use clap::{Arg, ArgAction, ArgMatches, Command};
use ployz_core::MachineId;
use ployz_core::authority::rule::Builder;
use ployz_core::authority::rule_draft::{RuleBasis, RuleTerms, default_platform};
use ployz_core::authority::{AutoDeployRule, PreviewBasis, RuleId, Signed, SignerKey, Timestamp};
use ployz_store::{
    ClosePreview, CommitSha, DeployPullRequestPreview, EnvironmentName, PrPlansQuery, PrPlansView,
    PreviewOutcome, PreviewRow, PreviewRuleQuery, PreviewRuleView, PreviewsQuery, PreviewsView,
    ProjectName, PullRequestNumber, RepositoryName, SetPrPlan,
};
use serde_json::json;

use super::deploy::approve::{Probe, pin_tags, probe};
use super::store::{self, Store, project, project_arg};
use super::{Error, leaf_matches};
use crate::cli::{Rerun, positional, switch, value, yes};
use crate::ui::{self, Cell, Table, Tone};

pub(super) fn group(command: Command) -> Command {
    command.about("List, deploy and close pull request previews")
}

fn repo_arg() -> Arg {
    value("repo", None)
        .value_name("REPOSITORY")
        .help("The repository, like acme/web [default: the Project's only one]")
}

fn number_arg() -> Arg {
    positional("number", true)
        .value_parser(clap::value_parser!(u64).range(1..))
        .help("The pull request's number")
}

pub(super) fn servers_arg() -> Arg {
    value("servers", None)
        .value_name("SERVER")
        .action(ArgAction::Append)
        .value_delimiter(',')
        .help("The Servers previews may run on, by name [default: those they run on now, else every Server that can hold one]")
}

pub(super) fn limit_arg() -> Arg {
    value("limit", None)
        .value_name("N")
        .value_parser(clap::value_parser!(u8).range(2..=12))
        .help("How many previews may be live at once, from 2 to 12")
}

pub(super) fn ls_command(command: Command) -> Command {
    command
        .about("List a repository's pull requests and their previews")
        .arg(repo_arg())
        .arg(project_arg())
        .arg(switch("closed", None).help("List closed pull requests instead of open ones"))
}

pub(super) fn deploy_command(command: Command) -> Command {
    command
        .about("Deploy a pull request's latest commit as a preview")
        .long_about(
            "Deploy a pull request's latest commit as a preview: a copy of the Environment \
             previews start from, with empty databases, on one of the Servers previews run on. \
             Each later push to a member's pull request redeploys it.",
        )
        .arg(number_arg())
        .arg(repo_arg())
        .arg(project_arg())
}

pub(super) fn close_command(command: Command) -> Command {
    command
        .about("Close a pull request's preview and delete its data")
        .long_about(
            "Take a pull request's preview off its Server and delete its copy and databases. \
             The pull request stays open and can deploy again, with empty databases.",
        )
        .arg(number_arg())
        .arg(repo_arg())
        .arg(project_arg())
        .arg(yes("Delete the preview's data without asking"))
}

pub(super) fn on_command(command: Command) -> Command {
    command
        .about("Turn previews on, or change what they copy and where they run")
        .long_about(
            "Sign the repository's preview rule with this device's key. Members' pull requests \
             may then deploy as previews: copies of the start-from Environment, with its \
             secrets, on the Servers you pick. Your Servers check the signature themselves.",
        )
        .arg(repo_arg())
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("The Environment previews copy [default: the one they copy now]"),
        )
        .arg(servers_arg())
        .arg(limit_arg())
        .arg(yes("Sign without asking"))
}

pub(super) fn off_command(command: Command) -> Command {
    command
        .about("Turn previews off: every preview closes and its data is deleted")
        .long_about(
            "Sign the last generation of the repository's preview rule with this device's key. \
             Your Servers refuse to start a preview under it again, and the pull requests stay \
             open.",
        )
        .arg(repo_arg())
        .arg(project_arg())
        .arg(yes("Turn previews off without asking"))
}

/// The repository `--repo` names, else the only one the Project's Services deploy from.
fn repository(
    store: &Store<'_>,
    matches: &ArgMatches,
    project: Option<&ProjectName>,
) -> Result<RepositoryName, Error> {
    if let Some(name) = matches.get_one::<String>("repo") {
        return Ok(RepositoryName::parse(name.as_str())?);
    }
    only(&store.read(&PrPlansQuery {
        project: project.cloned(),
    })?)
}

pub(super) fn only(plans: &PrPlansView) -> Result<RepositoryName, Error> {
    match plans.plans.as_slice() {
        [only] => Ok(only.repository.clone()),
        [] => Err(Error::not_found(format!(
            "No Service in {} deploys from a GitHub repository through the GitHub App.",
            plans.project.name
        ))),
        several => Err(Error::usage(format!(
            "Name the repository with --repo: {}",
            several
                .iter()
                .map(|plan| plan.repository.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// The previews of the repository the command names.
fn previews(
    store: &Store<'_>,
    matches: &ArgMatches,
    number: Option<PullRequestNumber>,
) -> Result<PreviewsView, Error> {
    let project = project(matches)?;
    let repository = repository(store, matches, project.as_ref())?;
    store.read(&PreviewsQuery {
        project,
        repository,
        number,
    })
}

/// The previews view and the row of the pull request the command names.
fn asked(store: &Store<'_>, matches: &ArgMatches) -> Result<(PreviewsView, PreviewRow), Error> {
    let number = PullRequestNumber::parse(
        *matches
            .get_one::<u64>("number")
            .expect("the number is required"),
    )?;
    let view = previews(store, matches, Some(number))?;
    let row = (view.pull_requests.iter())
        .find(|row| row.number == number)
        .cloned()
        .ok_or_else(|| {
            Error::not_found(format!("No pull request #{number} in {}.", view.repository))
        })?;
    Ok((view, row))
}

fn short(commit: &CommitSha) -> String {
    commit.as_str().chars().take(7).collect()
}

pub(super) fn ls(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = previews(&store, matches, None)?;
    let closed = matches.get_flag("closed");
    let start_from = view.settings.as_ref().map(|settings| &settings.start_from);
    let rows: Vec<&PreviewRow> = (view.pull_requests.iter())
        .filter(|row| row.open != closed)
        .collect();
    let empty = match closed {
        true => format!(
            "No closed pull request of {} has a preview.",
            view.repository
        ),
        false => format!("{} has no open pull requests.", view.repository),
    };
    let mut table = Table::new(
        ["PR", "TITLE", "PREVIEW", "ADDRESS", "COMMIT", "SERVER"],
        empty,
    );
    for row in &rows {
        let (state, address, commit, server) = cells(row, start_from);
        table.row([
            Cell::from(format!("#{}", row.number)),
            Cell::from(ui::escaped(&row.title)),
            state,
            Cell::from(address),
            Cell::from(commit),
            Cell::from(server),
        ]);
    }
    let mut json = serde_json::to_value(&view).expect("previews are JSON");
    if let Some(fields) = json.as_object_mut() {
        fields.insert("pull_requests".to_owned(), json!(rows));
    }
    let summary = match start_from {
        Some(start_from) => format!(
            "{} of {} previews live, each a copy of {start_from}.",
            view.live, view.limit
        ),
        None => format!(
            "Previews are off for {}. Turn them on with {}.",
            view.repository,
            store::next(
                matches,
                &["preview", "on", "--repo", view.repository.as_str()]
            )
        ),
    };
    out.reply(&json, || {
        ui::rows(&table);
        ui::stream(summary);
    })
}

/// A row's preview, address, commit and Server, as `ls` shows them.
fn cells(row: &PreviewRow, start_from: Option<&EnvironmentName>) -> (Cell, String, String, String) {
    let head = row.head.as_ref().map(short).unwrap_or_default();
    match &row.preview {
        PreviewOutcome::Live {
            address,
            head,
            server,
            newer,
            ..
        } => (
            Cell::status(
                if newer.is_some() {
                    "live, behind"
                } else {
                    "live"
                },
                Tone::Good,
            ),
            address.clone().unwrap_or_default(),
            short(head),
            server
                .as_ref()
                .map(|server| ui::short_id(&server.to_string()).to_owned())
                .unwrap_or_default(),
        ),
        PreviewOutcome::Deploying { head, .. } => (
            Cell::status("deploying", Tone::Change),
            String::new(),
            short(head),
            String::new(),
        ),
        PreviewOutcome::NotDeployed { why } => (
            match why {
                Some(why) => Cell::status(
                    format!("not deployed: {}", why.reason(start_from)),
                    Tone::Muted,
                ),
                None => Cell::from("not deployed"),
            },
            String::new(),
            head,
            String::new(),
        ),
        PreviewOutcome::Closed => (Cell::from("closed"), String::new(), head, String::new()),
    }
}

pub(super) fn deploy(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let (view, row) = asked(&store, matches)?;
    let Some(head) = row.head.clone() else {
        return Err(Error::conflict(format!(
            "Pull request #{} has no commit to deploy yet.",
            row.number
        )));
    };
    let deployed = store.write(&DeployPullRequestPreview {
        repository_id: view.repository_id,
        number: row.number,
        head: head.clone(),
        approval: None,
    })?;
    let follow = store::next(
        matches,
        &["preview", "ls", "--repo", view.repository.as_str()],
    );
    out.reply(&deployed, || {
        match deployed.admitted.is_empty() {
            true => ui::stream(format_args!(
                "#{}'s preview already runs {}.",
                row.number,
                short(&head)
            )),
            false => ui::stream(format_args!(
                "Deploying #{} at {} as a preview. {follow} shows it once it's live.",
                row.number,
                short(&head)
            )),
        }
        for skipped in &deployed.skipped {
            ui::note(&skipped.reason);
        }
    })
}

pub(super) fn close(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let (view, row) = asked(&store, matches)?;
    let environment = match &row.preview {
        PreviewOutcome::Live { environment, .. }
        | PreviewOutcome::Deploying { environment, .. } => environment.clone(),
        PreviewOutcome::NotDeployed { .. } | PreviewOutcome::Closed => {
            return Err(Error::not_found(format!(
                "Pull request #{} has no preview to close.",
                row.number
            )));
        }
    };
    crate::yes::ask(
        matches,
        &[format!(
            "Its copy, {environment}, and its databases are deleted. Pull request #{} stays \
             open and can deploy again, with empty databases.",
            row.number
        )],
        &format!("Close the preview of #{}?", row.number),
        "Nothing closed.",
        Rerun::again(root),
    )?;
    let closed = store.write(&ClosePreview {
        project: Some(view.project.name),
        environment: environment.clone(),
    })?;
    out.reply(&closed, || {
        ui::stream(format_args!(
            "Closing the preview of #{}: {environment} comes off its Server and its data is \
             deleted.",
            row.number
        ));
    })
}

pub(super) fn off(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = previews(&store, matches, None)?;
    let Some(settings) = &view.settings else {
        return out.done(
            &json!({ "repository": view.repository, "on": false }),
            format_args!("Previews are already off for {}.", view.repository),
        );
    };
    let signer = super::github_rule::signer(root)?;
    let kept = settings
        .rule
        .open()
        .map_err(|_| Error::conflict("The preview rule Ployz Cloud keeps doesn't read."))?;
    let basis = RuleBasis {
        namespace: kept.namespace.clone(),
        rules: vec![settings.rule.clone()],
        sources: Vec::new(),
        images: Vec::new(),
        target: Vec::new(),
        volumes: Default::default(),
        minted: Default::default(),
    };
    let device = SignerKey::Device(signer.public().into());
    let ended =
        AutoDeployRule::ending(&basis, kept.rule, Timestamp::now(), device).map_err(|_| {
            Error::conflict(format!("Previews are already off for {}.", view.repository))
        })?;
    let live = match view.live {
        0 => "No preview is live.".to_owned(),
        1 => "1 live preview closes and its databases are deleted.".to_owned(),
        live => format!("{live} live previews close and their databases are deleted."),
    };
    crate::yes::ask(
        matches,
        &[
            live,
            "Your Servers refuse to start a preview again, and the pull requests stay open."
                .to_owned(),
        ],
        &format!("Turn off previews for {}?", view.repository),
        "Nothing changed.",
        Rerun::again(root),
    )?;
    let signed = Signed::sign(&ended, &signer).map_err(Error::command)?;
    let plans = store.write(&SetPrPlan {
        project: Some(view.project.name.clone()),
        repository: view.repository.clone(),
        start_from: None,
        preview_rule: Some(Box::new(signed)),
        preview_cap: None,
    })?;
    out.reply(&plans, || {
        ui::stream(format_args!("Previews are off for {}.", view.repository));
    })
}

pub(super) fn on(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let project = project(matches)?;
    let repository = repository(&store, matches, project.as_ref())?;
    let plans = sign(root, &store, (project, repository.clone()))?;
    out.reply(&plans, || {
        ui::stream(format_args!(
            "Previews are on for {repository}. Deploy one with {}.",
            store::next(
                matches,
                &["preview", "deploy", "NUMBER", "--repo", repository.as_str()]
            )
        ));
    })
}

/// Sign `repository`'s preview rule with this device's key, after showing what it
/// approves, and keep it: previews copy `--from` (else what they copy now) on `--servers`
/// (else where they run now, else every Server that can hold one), up to `--limit` live.
pub(super) fn sign(
    root: &ArgMatches,
    store: &Store<'_>,
    (project, repository): (Option<ProjectName>, RepositoryName),
) -> Result<PrPlansView, Error> {
    let matches = leaf_matches(root);
    let previews = store.read(&PreviewsQuery {
        project: project.clone(),
        repository: repository.clone(),
        number: None,
    })?;
    let kept_from = match &previews.settings {
        Some(settings) => Some(settings.start_from.clone()),
        None => store
            .read(&PrPlansQuery {
                project: project.clone(),
            })?
            .plans
            .into_iter()
            .find(|plan| plan.repository == repository)
            .and_then(|plan| plan.start_from),
    };
    let start_from = match matches.get_one::<String>("from") {
        Some(from) => EnvironmentName::parse(from.as_str())?,
        None => kept_from.ok_or_else(|| {
            Error::usage("Name the Environment previews copy with --from, like staging")
        })?,
    };
    let view = store.read(&PreviewRuleQuery {
        project: project.clone(),
        repository: repository.clone(),
        start_from: start_from.clone(),
    })?;
    let enforcing = match probe(matches) {
        Probe::Signing(enforcing) => enforcing,
        Probe::NoClusterKey => {
            return Err(Error::unavailable(
                "No Server reported the Cluster's key, so this device can't sign for it yet.",
            ));
        }
        Probe::Unknown => {
            return Err(Error::unavailable(
                "No Server answered, so this device couldn't read the Cluster's key. Try again.",
            ));
        }
    };
    let name = |machine: &MachineId| {
        (enforcing.names.get(machine))
            .cloned()
            .unwrap_or_else(|| ui::short_id(&machine.to_string()).to_owned())
    };
    let servers = servers(matches, &view, &name)?;
    let limit = match matches.try_get_one::<u8>("limit").ok().flatten() {
        Some(limit) => NonZeroU8::new(*limit).expect("--limit is at least 2"),
        None => view.limit,
    };
    let signer = super::github_rule::signer(root)?;
    let images: Vec<_> = (view.target.iter())
        .filter(|spec| view.images.iter().any(|image| image.service == spec.name))
        .cloned()
        .collect();
    let pinned = pin_tags(matches, &images)?;
    let pins: BTreeMap<String, String> = (images.iter())
        .filter_map(|spec| {
            let pin = pinned.get(&spec.name)?;
            Some((spec.container.image.clone(), pin.clone()))
        })
        .collect();
    let owner = super::github_rule::owner(
        matches,
        (repository.as_str(), previews.repository_id.get()),
        "turn previews on again",
    )?;
    let mut basis = serde_json::to_value(&view).expect("a preview rule view is JSON");
    if let Some(fields) = basis.as_object_mut() {
        fields.insert("pins".to_owned(), json!(pins));
    }
    let basis: PreviewBasis = serde_json::from_value(basis)
        .map_err(|_| Error::conflict("Ployz Cloud's preview rule view doesn't read."))?;
    let mut machines = servers.clone();
    machines.sort_unstable();
    let rule = AutoDeployRule::draft_preview(
        &basis,
        RuleTerms {
            cluster: enforcing.cluster,
            machines,
            owner_id: owner,
            builder: Builder::pinned(),
            platform: default_platform(),
            new_rule: RuleId::from_bytes(uuid::Uuid::new_v4().into_bytes()),
            issued_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
        },
    )
    .map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::Conflict,
            format!("Previews can't copy {start_from}"),
            error,
        )
    })?;
    crate::yes::ask(
        matches,
        &approves(&view, (&repository, &start_from), &servers, &name, limit),
        "Sign these preview settings with this device's key?",
        "Nothing signed.",
        Rerun::again(root),
    )?;
    let signed = Signed::sign(&rule, &signer).map_err(Error::command)?;
    store.write(&SetPrPlan {
        project,
        repository,
        start_from: Some(start_from),
        preview_rule: Some(Box::new(signed)),
        preview_cap: Some(limit),
    })
}

/// The Servers `--servers` names, else those the kept rule names that can still hold a
/// preview, else every Server that can hold one.
fn servers(
    matches: &ArgMatches,
    view: &PreviewRuleView,
    name: &impl Fn(&MachineId) -> String,
) -> Result<Vec<MachineId>, Error> {
    let holding: Vec<MachineId> = (view.servers.iter())
        .filter(|server| server.holds)
        .map(|server| server.machine_id)
        .collect();
    let named: Vec<&String> = matches
        .try_get_many::<String>("servers")
        .ok()
        .flatten()
        .map(Iterator::collect)
        .unwrap_or_default();
    if named.is_empty() {
        let kept: Vec<MachineId> = (view.rule.iter())
            .filter_map(|rule| rule.open().ok())
            .filter(|rule| !rule.ended)
            .flat_map(|rule| rule.machines)
            .filter(|machine| holding.contains(machine))
            .collect();
        let chosen = if kept.is_empty() { holding } else { kept };
        if chosen.is_empty() {
            return Err(Error::unavailable(
                "No Server can hold a preview: upgrade one, or let one take Services.",
            ));
        }
        return Ok(chosen);
    }
    named
        .into_iter()
        .map(|asked| {
            holding
                .iter()
                .find(|machine| name(machine) == *asked || machine.to_string() == *asked)
                .copied()
                .ok_or_else(|| {
                    let valid: Vec<String> = holding.iter().map(name).collect();
                    Error::not_found(format!(
                        "{asked} can't hold a preview. Servers that can: {}",
                        valid.join(", ")
                    ))
                })
        })
        .collect()
}

/// What signing the preview rule approves, line by line, as the dashboard's sheet lists it.
fn approves(
    view: &PreviewRuleView,
    (repository, start_from): (&RepositoryName, &EnvironmentName),
    servers: &[MachineId],
    name: &impl Fn(&MachineId) -> String,
    limit: NonZeroU8,
) -> Vec<String> {
    let gets = match view.secrets.as_slice() {
        [] => format!("Gets: a copy of {start_from}, which has no secrets"),
        secrets => format!(
            "Gets: a copy of {start_from} with its secrets: {}",
            secrets.join(", ")
        ),
    };
    let built: Vec<String> = (view.sources.iter())
        .map(|source| source.service.to_string())
        .collect();
    let images: Vec<String> = (view.images.iter())
        .map(|image| image.service.to_string())
        .collect();
    let services = [
        (!built.is_empty()).then(|| format!("{} built from the pull request", built.join(", "))),
        (!images.is_empty()).then(|| format!("{} as in {start_from}", images.join(", "))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("; ");
    vec![
        format!("Who: members of your Organization deploy pull requests to {repository}"),
        gets,
        format!(
            "Where: {}, up to {limit} live at once",
            servers.iter().map(name).collect::<Vec<_>>().join(", ")
        ),
        format!(
            "Services: {}",
            if services.is_empty() {
                "none"
            } else {
                &services
            }
        ),
        "Databases: start empty".to_owned(),
        "Not covered: anyone else's pull request".to_owned(),
    ]
}
