//! `ployz github rule`: which branches deploy on push, and turning that off with this
//! computer's Device key. It asks the Servers, never Cloud: each Server checks the signed end
//! and refuses every older generation of the rule from then on.

use std::collections::BTreeSet;

use clap::{ArgMatches, Command};
use ployz_client::drive::branch_rules::{self, BranchRule, BranchRules};
use ployz_core::{Hint, MachineId, Namespace, RpcErrorCode, authority::Signer};
use serde::Serialize;

use super::{Error, config_path, leaf_matches, place, route, runtime};
use crate::cli::value;
use crate::connect::Client;
use crate::ui::{self, Gaps, Table};

pub(super) fn group(command: Command) -> Command {
    command
        .about("See and turn off deploy on push")
        .after_help("Anyone who can push to a branch that deploys on push can change what runs.")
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

pub(super) fn ls_command(command: Command) -> Command {
    place::scoped(command)
        .about("List the branches that deploy on push")
        .long_about(
            "List each branch that deploys an Environment's Services on push, as the Servers \
             hold it, and each one turned off.",
        )
}

pub(super) fn end_command(command: Command) -> Command {
    place::scoped(command)
        .about("Turn off deploy on push for a branch")
        .long_about(
            "Turn off deploy on push for a branch, signed with this computer's Device key. It \
             stops for every Service the branch deploys in the Environment. They keep running.",
        )
        .after_help(concat!(
            "Examples:\n",
            "  ployz github rule end\n",
            "  ployz github rule end --branch acme/web:main"
        ))
        .arg(value("branch", None).value_name("BRANCH").help(
            "The branch to turn off, as main or acme/web:main [default: the only one that is on]",
        ))
}

/// One branch as both commands print it.
#[derive(Serialize)]
struct Row {
    repository: String,
    branch: String,
    services: Vec<String>,
    on: bool,
    /// The Servers that still deploy each push.
    on_servers: Vec<String>,
}

impl Row {
    fn of(rule: &BranchRule, gaps: &Gaps) -> Self {
        let (repository, branch) = rule.source();
        Self {
            repository: repository.to_owned(),
            branch: branch.to_owned(),
            services: rule.services().map(ToString::to_string).collect(),
            on: !rule.on.is_empty(),
            on_servers: rule.on.iter().map(|machine| gaps.name(machine)).collect(),
        }
    }

    /// `on`, `off`, or the Servers where a turn-off hasn't landed.
    fn state(&self, ended: bool) -> String {
        match (self.on, ended) {
            (false, _) => "off".to_owned(),
            (true, false) => "on".to_owned(),
            (true, true) => format!("off, but still on at {}", self.on_servers.join(", ")),
        }
    }
}

/// The Environment `root` names and its branch rules, on or off.
async fn read(root: &ArgMatches) -> Result<(Client, Namespace, BranchRules), Error> {
    let leaf = leaf_matches(root);
    let context = leaf.get_one::<String>("context").map(String::as_str);
    let mut client = route::connect_full(leaf, context).await?;
    let mut found = branch_rules::read(&mut client).await?;
    let live = ployz_client::patch::read_live(&mut client).await?;
    let namespace = place::resolve(
        &crate::scope::Scope::flags(leaf)?.at(),
        (live.namespaces()).chain(found.rules.iter().map(BranchRule::namespace)),
    )?;
    found.rules.retain(|rule| *rule.namespace() == namespace);
    Ok((client, namespace, found))
}

fn gaps(found: &BranchRules) -> Gaps {
    Gaps::from_parts(found.failures.clone(), Vec::new()).observed(&found.machines)
}

pub(super) fn ls(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let (_, namespace, found) = runtime()?.block_on(read(root))?;
    let gaps = gaps(&found);
    let mut table = Table::new(
        ["REPOSITORY", "BRANCH", "SERVICES", "DEPLOY ON PUSH"],
        format!("No branch deploys on push in {namespace}."),
    );
    let mut rows = Vec::new();
    for rule in &found.rules {
        let row = Row::of(rule, &gaps);
        table.row([
            row.repository.clone(),
            row.branch.clone(),
            row.services.join(", "),
            row.state(rule.ended()),
        ]);
        rows.push(row);
    }
    Ok(out.fanout("rules", &rows, &gaps, || ui::rows(&table))?)
}

pub(super) fn end(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let signer = signer(&config_path(leaf)?)?;
    let named = leaf.get_one::<String>("branch").map(String::as_str);
    let (row, gaps, was_on) = runtime()?.block_on(async {
        let (mut client, namespace, found) = read(root).await?;
        let rule = picked(&found.rules, named, &namespace)?;
        let after = branch_rules::end(&mut client, rule, &signer).await?;
        let gaps = gaps(&after);
        let ended = after.rules.first().unwrap_or(rule);
        let named: BTreeSet<MachineId> = (after.machines.iter())
            .map(|machine| machine.machine.id)
            .filter(|machine| rule.names(machine))
            .collect();
        if !named.is_empty() && named.iter().all(|machine| ended.on.contains(machine)) {
            gaps.warn();
            return Err(Error::conflict("No Server turned off deploy on push."));
        }
        Ok((Row::of(ended, &gaps), gaps, !rule.ended()))
    })?;
    Ok(out.fanout("rule", &row, &gaps, || {
        let Row {
            repository,
            branch,
            services,
            ..
        } = &row;
        let services = services.join(", ");
        ui::stream(match was_on {
            true => format!(
                "Turned off deploy on push from {repository} {branch}. Still running: {services}."
            ),
            false => format!("Deploy on push from {repository} {branch} was already off."),
        });
    })?)
}

/// The rule `--branch` names, else the only one that is on, else the only one turned off.
fn picked<'a>(
    rules: &'a [BranchRule],
    named: Option<&str>,
    namespace: &Namespace,
) -> Result<&'a BranchRule, Error> {
    let full = |rule: &BranchRule| {
        let (repository, branch) = rule.source();
        format!("{repository}:{branch}")
    };
    let matching: Vec<&BranchRule> = (rules.iter())
        .filter(|rule| named.is_none_or(|named| named == rule.source().1 || named == full(rule)))
        .collect();
    let on: Vec<&BranchRule> = (matching.iter().copied())
        .filter(|rule| !rule.ended())
        .collect();
    let valid = |rules: &[&BranchRule]| Hint::Valid(rules.iter().map(|rule| full(rule)).collect());
    match (&on[..], &matching[..]) {
        ([only], _) | ([], [only]) => Ok(only),
        ([], []) => {
            let error = Error::not_found(match named {
                Some(named) => format!("{named} doesn't deploy on push in {namespace}."),
                None => format!("No branch deploys on push in {namespace}."),
            });
            let every: Vec<&BranchRule> = rules.iter().collect();
            Err(match every.is_empty() {
                true => error,
                false => error.hint(valid(&every)),
            })
        }
        ([], several) | (several, _) => Err(Error::choice_required(format!(
            "More than one branch deploys on push in {namespace}; name one with --branch."
        ))
        .hint(valid(several))),
    }
}

fn signer(config: &std::path::Path) -> Result<Signer, Error> {
    match crate::device::key::load(&crate::device::key::path(config))? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no Device key, so it can't turn off deploy on push.",
        )
        .hint(Hint::Next("ployz login".into()))),
    }
}
