//! `ployz github rule`: which branches deploy on push, and turning that off with this
//! computer's Device key. It asks the Servers, never Cloud: each Server checks the signed end
//! and refuses every older generation of the rule from then on.

use clap::{ArgMatches, Command};
use ployz_client::drive::branch_rules::{self, BranchRule, BranchRules, BranchState, TurnedOff};
use ployz_core::{
    Hint, MachineFailure, MachineObservation, Namespace, RpcError, RpcErrorCode, authority::Signer,
};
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
             hold it, and each one turned off. A branch is off once every Server it deploys on \
             said so.",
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
    /// `on`, `turning_off` or `off`.
    state: &'static str,
    /// The Servers that still deploy each push.
    on_servers: Vec<String>,
    /// The Servers that didn't say whether they still deploy it.
    silent_servers: Vec<String>,
}

impl Row {
    fn of(rule: &BranchRule, gaps: &Gaps) -> Self {
        let (repository, branch) = rule.source();
        Self {
            repository: repository.to_owned(),
            branch: branch.to_owned(),
            services: rule.services().map(ToString::to_string).collect(),
            state: match rule.state() {
                BranchState::On => "on",
                BranchState::TurningOff => "turning_off",
                BranchState::Off => "off",
            },
            on_servers: rule.on().map(|machine| gaps.name(&machine)).collect(),
            silent_servers: rule.silent().map(|machine| gaps.name(&machine)).collect(),
        }
    }

    /// The Servers a turn-off hasn't landed on, for a person.
    fn left(&self) -> String {
        let still = (!self.on_servers.is_empty())
            .then(|| format!("still on at {}", self.on_servers.join(", ")));
        let silent = (!self.silent_servers.is_empty())
            .then(|| format!("no word from {}", self.silent_servers.join(", ")));
        still
            .into_iter()
            .chain(silent)
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn state(&self, state: BranchState) -> String {
        match state {
            BranchState::On => "on".to_owned(),
            BranchState::TurningOff => format!("turning off: {}", self.left()),
            BranchState::Off => "off".to_owned(),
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

fn gaps(failures: &[MachineFailure<RpcError>], machines: &[MachineObservation]) -> Gaps {
    Gaps::from_parts(failures.to_vec(), Vec::new()).observed(machines)
}

pub(super) fn ls(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let (_, namespace, found) = runtime()?.block_on(read(root))?;
    let gaps = gaps(&found.failures, &found.machines);
    let mut table = Table::new(
        ["REPOSITORY", "BRANCH", "SERVICES", "DEPLOY ON PUSH"],
        none_on(&namespace, &gaps),
    );
    let mut rows = Vec::new();
    for rule in &found.rules {
        let row = Row::of(rule, &gaps);
        table.row([
            row.repository.clone(),
            row.branch.clone(),
            row.services.join(", "),
            row.state(rule.state()),
        ]);
        rows.push(row);
    }
    Ok(out.fanout("rules", &rows, &gaps, || ui::rows(&table))?)
}

pub(super) fn end(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let signer = signer(&config_path(leaf)?)?;
    let named = leaf.get_one::<String>("branch").map(String::as_str);
    let (row, gaps, before, after) = runtime()?.block_on(async {
        let (mut client, namespace, found) = read(root).await?;
        let rule = picked(
            &found.rules,
            named,
            &namespace,
            &gaps(&found.failures, &found.machines),
        )?;
        let TurnedOff {
            rule: ended,
            machines,
            failures,
        } = branch_rules::end(&mut client, rule, &signer).await?;
        let gaps = gaps(&failures, &machines);
        let row = Row::of(&ended, &gaps);
        if ended.state() == BranchState::On {
            gaps.warn_that("it still deploys each push");
            return Err(not_turned_off(&row, ended.on_again_since(rule)));
        }
        Ok((row, gaps, rule.state(), ended.state()))
    })?;
    Ok(out.fanout("rule", &row, &gaps, || {
        let from = format!("{} {}", row.repository, row.branch);
        let services = row.services.join(", ");
        ui::stream(match (before, after) {
            (BranchState::Off, BranchState::Off) => {
                format!("Deploy on push from {from} was already off.")
            }
            (_, BranchState::Off) => {
                format!("Turned off deploy on push from {from}. Still running: {services}.")
            }
            (_, BranchState::On | BranchState::TurningOff) => {
                format!("Turning off deploy on push from {from}: {}.", row.left())
            }
        });
    })?)
}

/// Why a branch still deploys on push though its end was handed out: no Server took it.
fn not_turned_off(row: &Row, again: bool) -> Error {
    let from = format!("{} {}", row.repository, row.branch);
    if again {
        return Error::conflict(format!(
            "Someone turned on deploy on push from {from} again, so it's still on."
        ));
    }
    let nothing = format!("Nothing was turned off: no Server took it, so {from} still deploys.");
    match &row.silent_servers[..] {
        [] => Error::conflict(nothing),
        silent => Error::coded(
            RpcErrorCode::Unavailable,
            format!(
                "{nothing} Run this again once {} is back.",
                silent.join(", ")
            ),
        ),
    }
}

/// No rule was found, which a Server that didn't answer may still hold.
fn none_on(namespace: &Namespace, unread: &Gaps) -> String {
    match unread.is_complete() {
        true => format!("No branch deploys on push in {namespace}."),
        false => format!(
            "{} didn't answer, and the other Servers know of no such branch in {namespace}.",
            unread.listed()
        ),
    }
}

/// The rule `--branch` names, else the only one that is on, else the only one turned off.
fn picked<'a>(
    rules: &'a [BranchRule],
    named: Option<&str>,
    namespace: &Namespace,
    unread: &Gaps,
) -> Result<&'a BranchRule, Error> {
    let full = |rule: &BranchRule| {
        let (repository, branch) = rule.source();
        format!("{repository}:{branch}")
    };
    let matching: Vec<&BranchRule> = (rules.iter())
        .filter(|rule| named.is_none_or(|named| named == rule.source().1 || named == full(rule)))
        .collect();
    let on: Vec<&BranchRule> = (matching.iter().copied())
        .filter(|rule| rule.state() == BranchState::On)
        .collect();
    let valid = |rules: &[&BranchRule]| Hint::Valid(rules.iter().map(|rule| full(rule)).collect());
    match (&on[..], &matching[..]) {
        ([only], _) | ([], [only]) => Ok(only),
        ([], []) => {
            let error = Error::not_found(match named {
                Some(named) if unread.is_complete() => {
                    format!("{named} doesn't deploy on push in {namespace}.")
                }
                _ => none_on(namespace, unread),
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
