//! `ployz github rule`: ending the standing approval of every push to one branch, and what
//! `ployz deploy` shows and reads when it signs that approval with this CLI's Device key.
//! Cloud only keeps and relays the signed rule: each Server checks the signature, the
//! builder's GitHub tokens, the branch head and the settings before it runs anything.

use clap::{ArgMatches, Command};
use ployz_core::authority::SourceSummary;
use ployz_core::authority::rule::Builder;
use ployz_core::authority::shown::Shown;
use ployz_core::authority::{
    AutoDeployRule, Births, RuleId, RuleSource, RuleSummary, Signed, Signer, SignerKey, Timestamp,
};
use ployz_core::{RpcErrorCode, ServiceName};
use ployz_store::{ApproveRule, RuleQuery, RuleState};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::store;
use super::{Error, leaf_matches};
use crate::ui::{Cell, Table, Tone};

pub(super) fn group(command: Command) -> Command {
    command
        .about("Deploy every push of a branch on servers that enforce device approval")
        .after_help(
            "A deploy that builds from GitHub approves it. Revoke it with ployz github rule end.",
        )
}

/// The verb an older script still calls, kept hidden: it says where turning the rule on went.
pub(super) fn approve_command(command: Command) -> Command {
    command.hide(true).arg(
        clap::Arg::new("args")
            .num_args(0..)
            .trailing_var_arg(true)
            .allow_hyphen_values(true),
    )
}

pub(super) fn approve(_: &ArgMatches, _: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    Err(Error::coded(
        RpcErrorCode::InvalidArgument,
        ployz_store::RULE_APPROVE_GONE,
    ))
}

pub(super) fn ls_command(command: Command) -> Command {
    store::scoped(command)
        .about("List the Environment's automatic deploy rules")
        .long_about(
            "List each automatic deploy rule: the branch or image repository it deploys from, \
             its services, and whether it is on, waits for your next deploy after a service it \
             covers changed, or revoked.",
        )
}

pub(super) fn ls(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = store.read(&RuleQuery {
        environment: store::environment(matches)?,
        staged: false,
    })?;
    let rules = view.listed();
    let mut table = Table::new(["FROM", "SERVICES", "STATE"], "No automatic deploy rules.");
    for rule in &rules {
        let tone = match rule.state {
            RuleState::On => Tone::Good,
            RuleState::WaitsForDeploy => Tone::Change,
            RuleState::Revoked => Tone::Muted,
        };
        table.row([
            Cell::from(rule.from.clone()),
            Cell::from(
                rule.services
                    .iter()
                    .map(ServiceName::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Cell::status(rule.state.as_str(), tone),
        ]);
    }
    out.list(&json!({ "rules": rules }), &table)
        .map_err(Into::into)
}

pub(super) fn end_command(command: Command) -> Command {
    store::scoped(command)
        .about("Revoke automatic deploys")
        .long_about(
            "Sign the last generation of an automatic deploy rule with this device's key: a \
             branch's, or an image repository's. Your servers refuse every build and deploy \
             under the rule from then on.",
        )
        .arg(
            clap::Arg::new("branch")
                .long("branch")
                .value_name("BRANCH")
                .conflicts_with("image")
                .help(
                    "The branch whose pushes stop deploying, when several have a rule, as main \
                     or acme/web:main",
                ),
        )
        .arg(
            clap::Arg::new("image")
                .long("image")
                .value_name("REPOSITORY")
                .help(
                    "The image repository whose pushed images stop deploying, as \
                     ghcr.io/acme/web",
                ),
        )
}

/// What the command did, for `--json`.
#[derive(Serialize)]
struct Ended<'a> {
    rule: RuleId,
    generation: u64,
    ended: bool,
    repository: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    builder: Option<&'a Builder>,
    services: Vec<&'a ServiceName>,
}

pub(super) fn end(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let signer = signer(root)?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let view = store.read(&RuleQuery {
        environment: environment.clone(),
        staged: false,
    })?;
    let basis = view.basis();
    let branch = matches.get_one::<String>("branch");
    let image = matches.get_one::<String>("image");
    let matching: Vec<AutoDeployRule> = (view.own().into_iter())
        .filter(|kept| match &kept.source {
            RuleSource::Github(github) => {
                image.is_none()
                    && branch.is_none_or(|named| {
                        github.branch == *named
                            || format!("{}:{}", github.repository, github.branch) == *named
                    })
            }
            RuleSource::Registry(registry) => {
                branch.is_none()
                    && image.is_none_or(|named| {
                        ployz_core::registry_image(named).is_ok_and(|named| {
                            named.host == registry.host && named.repository == registry.repository
                        })
                    })
            }
        })
        .collect();
    let live: Vec<&AutoDeployRule> = matching.iter().filter(|kept| !kept.ended).collect();
    let kept = match (live.as_slice(), matching.is_empty()) {
        ([], false) => {
            return out
                .done(
                    &serde_json::json!({ "ended": true }),
                    "Automatic deploys are already revoked for this environment.",
                )
                .map_err(Into::into);
        }
        ([one], _) => one.rule,
        ([], true) => {
            return Err(Error::coded(
                RpcErrorCode::NotFound,
                format!(
                    "{} has no automatic deploy rule to end.",
                    view.environment.name
                ),
            ));
        }
        (several, _) => {
            let names: Vec<String> = (several.iter())
                .map(|kept| match &kept.source {
                    RuleSource::Github(github) => {
                        format!("--branch {}:{}", github.repository, github.branch)
                    }
                    RuleSource::Registry(registry) => format!("--image {}", registry.name()),
                })
                .collect();
            return Err(Error::coded(
                RpcErrorCode::InvalidArgument,
                format!(
                    "Several automatic deploy rules are on. Name one: {}.",
                    names.join(", ")
                ),
            ));
        }
    };
    let rule = AutoDeployRule::ending(
        &basis,
        kept,
        Timestamp::now(),
        SignerKey::Device(signer.public().into()),
    )
    .map_err(|_| {
        Error::coded(
            RpcErrorCode::NotFound,
            format!(
                "{} has no automatic deploy rule to end.",
                view.environment.name
            ),
        )
    })?;
    store.write(&ApproveRule {
        environment,
        rule: Box::new(Signed::sign(&rule, &signer).map_err(Error::command)?),
        births: Births::new(),
    })?;
    let (repository, branch, builder) = match &rule.source {
        RuleSource::Github(github) => {
            crate::ui::stream(format_args!(
                "Automatic deploys are revoked. Pushes to {} deploy again after your next deploy.",
                github.branch
            ));
            (
                github.repository.clone(),
                Some(github.branch.as_str()),
                Some(&github.builder),
            )
        }
        RuleSource::Registry(registry) => {
            crate::ui::stream(format_args!(
                "Automatic deploys are revoked. Images pushed to {} no longer deploy.",
                registry.name()
            ));
            (registry.name(), None, None)
        }
    };
    out.json_only(&Ended {
        rule: rule.rule,
        generation: rule.generation,
        ended: true,
        repository,
        branch,
        builder,
        services: rule.services.iter().map(|service| &service.name).collect(),
    })
    .map_err(Into::into)
}

/// This CLI's Device signer. Only a Device signs a rule: it stands for every future push.
pub(super) fn signer(root: &ArgMatches) -> Result<Signer, Error> {
    let key = crate::device::key::path(&super::config_path(root)?);
    match crate::device::key::load(&key)? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no device key, so it can't sign a rule. Run ployz login \
             and approve this computer with your passkey.",
        )),
    }
}

#[derive(Deserialize)]
struct Repository {
    repository_id: u64,
    owner_id: u64,
}

/// The repository owner's GitHub ID, which each GitHub token the rule takes must name.
/// `then` is what the person runs once they reconnect, such as `deploy again`.
pub(super) fn owner(
    root: &ArgMatches,
    (repository, repository_id): (&str, u64),
    then: &str,
) -> Result<u64, Error> {
    let found: Repository =
        super::github::read_repository(root, "branches", &json!({ "repository": repository }))?;
    if found.repository_id != repository_id {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "{repository} now names another repository. Connect your services to it again, then {then}."
            ),
        ));
    }
    Ok(found.owner_id)
}

pub(super) fn withdrawn(withdrawal: &AutoDeployRule) {
    crate::ui::stream(withdrawal_line(withdrawal));
}

pub(super) fn withdrawal_line(withdrawal: &AutoDeployRule) -> String {
    let from = match &withdrawal.source {
        ployz_core::authority::RuleSource::Github(github) => {
            format!("pushes to {}", Shown::text(&github.branch))
        }
        ployz_core::authority::RuleSource::Registry(registry) => {
            format!("images from {}", Shown::text(&registry.name()))
        }
    };
    match withdrawal.ended {
        true => format!("  ends        approval of {from}"),
        false => format!("  withdraws   them from {from}"),
    }
}

/// What the person approves, before it is signed. The summary's strings came through
/// [`Shown`] already.
pub(super) fn show(environment: &str, summary: &RuleSummary, on_push: bool) {
    for line in lines(environment, summary, on_push) {
        crate::ui::stream(line);
    }
    if matches!(summary.source, SourceSummary::Github { pinned: false, .. }) {
        crate::ui::note("This rule pins a builder other than Ployz's own release.");
    }
}

pub(super) fn lines(environment: &str, summary: &RuleSummary, on_push: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let what = if on_push {
        "automatic deploys"
    } else {
        "builds"
    };
    lines.push(format!(
        "Approving {what} for {}:",
        Shown::text(environment)
    ));
    lines.push(format!("  namespace   {}", summary.namespace));
    match &summary.source {
        SourceSummary::Github {
            repository,
            branch,
            workflow,
            builder,
            ..
        } => {
            lines.push(format!("  repository  {repository} on {branch}"));
            let when = if on_push {
                "on push and on rebuilds you approve"
            } else {
                "on deploys you approve"
            };
            lines.push(format!("  workflow    {workflow}, {when}"));
            lines.push(format!("  builder     {builder}"));
        }
        SourceSummary::Registry { repository } => {
            lines.push(format!("  images      every one pushed to {repository}"));
        }
    }
    lines.push(format!("  servers     {} in the cluster", summary.servers));
    let changed: Vec<&str> = summary
        .services
        .iter()
        .filter(|service| !service.changes.is_empty())
        .map(|service| service.name.as_str())
        .collect();
    if !changed.is_empty() {
        lines.push(format!(
            "  changed     {} since the last approval",
            changed.join(", ")
        ));
    }
    for service in &summary.services {
        lines.push(format!("  {}", service.name));
        if !service.builds.is_empty() {
            lines.push(format!("    builds    {}", service.builds));
        }
        if !service.changes.is_empty() {
            lines.push(format!("    changed   {}", service.changes.join(", ")));
        }
        for line in &service.settings {
            lines.push(format!("    {line}"));
        }
    }
    lines
}
