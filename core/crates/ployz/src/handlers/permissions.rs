//! `ployz permissions`: what Cloud's rules let you, an agent acting as you, or a token
//! you can see do. Cloud evaluates every rule; this only shows its answer.

use std::io::Write as _;

use clap::{ArgMatches, Command};
use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::{Error, account::in_cloud, leaf_matches};
use crate::cli::{positional, switch, value};
use crate::cloud;
use crate::ui::{self, Cell, Table, Tone};

pub(super) fn show_command(command: Command) -> Command {
    command
        .about("Show what you may do, what asks someone first and what's refused, and the rule behind each")
        .arg(
            value("env", None)
                .value_name("ENVIRONMENT")
                .global(true)
                .help("Answer for this Environment, by name; without it, for the Organization"),
        )
        .arg(
            value("project", None)
                .value_name("PROJECT")
                .global(true)
                .help("The Project of --env, needed when several have an Environment by that name"),
        )
        .arg(
            value("as", None)
                .value_name("WHO")
                .global(true)
                .help("agent for an agent acting as you, or a token's ID from Organization → Tokens in Ployz Cloud"),
        )
        .subcommand_required(false)
        .after_help(
            "Examples:\n  ployz permissions --env production\n  ployz permissions --as agent --env production\n  ployz permissions check deploy --env production",
        )
}

pub(super) fn allow_command(command: Command) -> Command {
    rule_command(
        command,
        "Let an action go ahead without asking, as an Organization rule",
    )
}

pub(super) fn ask_command(command: Command) -> Command {
    rule_command(
        command,
        "Make an action wait for a person's yes, as an Organization rule",
    )
}

pub(super) fn deny_command(command: Command) -> Command {
    rule_command(command, "Refuse an action, as an Organization rule")
}

fn rule_command(command: Command, about: &'static str) -> Command {
    command
        .about(about)
        .arg(positional("action", true).help("A change: deploy, retry, save, sync, remove, cancel or shut_down"))
        .arg(
            value("for", None)
                .value_name("KIND")
                .value_parser(["full", "agent", "ci"])
                .help("Only for this kind of login: full (you), agent, or ci (a token); without it, for everyone"),
        )
        .after_help(
            "Examples:\n  ployz permissions ask deploy --env production --for agent\n  ployz permissions deny remove --for ci",
        )
}

pub(super) fn rm_command(command: Command) -> Command {
    command
        .about("Remove an Organization rule")
        .arg(positional("id", true).help("The rule's ID, from ployz permissions"))
}

pub(super) fn check_command(command: Command) -> Command {
    command
        .about("Answer one action without running it: exit 0 when allowed, 4 when it asks first, 5 when refused")
        .arg(positional("action", true).help("An action from ployz permissions, e.g. deploy or servers:remove"))
        .arg(switch("destroys", None).help("Answer for a change that destroys something, such as a deploy that drops a service"))
}

#[derive(Deserialize, Serialize)]
struct Answer {
    #[serde(rename = "as")]
    who: Who,
    environment: Option<Environment>,
    rules: Vec<Effective>,
    organization_rules: Vec<OrganizationRule>,
    /// Each Protected Environment's PROJECT/ENV, where the built-in Protected rule holds.
    #[serde(default)]
    protected: Vec<String>,
}

/// A rule an owner or admin set, as Cloud lists it.
#[derive(Deserialize, Serialize)]
struct OrganizationRule {
    id: String,
    effect: Effect,
    action: String,
    /// PROJECT/ENV, `removed` once its Environment is gone, or none for every Environment.
    place: Option<String>,
    /// `full`, `agent` or `ci`, or none for every kind of login.
    kind: Option<String>,
    #[serde(default)]
    token: Option<String>,
    set_by: Option<String>,
    set_at: String,
}

#[derive(Deserialize, Serialize)]
struct Who {
    kind: String,
    name: Option<String>,
    role: Option<String>,
    via: String,
}

#[derive(Deserialize, Serialize)]
struct Environment {
    place: String,
    protected: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Effect {
    Allow,
    Ask,
    Deny,
}

impl Effect {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Answerer {
    Person,
    Protector,
    You,
}

/// What an action gets, when it destroys nothing.
#[derive(Deserialize, Serialize)]
struct Effective {
    action: String,
    #[serde(flatten)]
    outcome: Outcome,
    /// What it gets when it destroys something, when that differs.
    destroying: Option<Outcome>,
}

#[derive(Deserialize, Serialize)]
struct Outcome {
    effect: Effect,
    answers: Option<Answerer>,
    reason: Option<String>,
    rule: Rule,
}

#[derive(Deserialize, Serialize)]
struct Rule {
    id: String,
    action: String,
    who: String,
    place: Option<String>,
    source: String,
}

fn ask(root: &ArgMatches, action: Option<&str>) -> Result<Answer, Error> {
    let matches = leaf_matches(root);
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for name in ["env", "project", "as"] {
        if let Some(given) = matches.get_one::<String>(name) {
            query.append_pair(name, given);
        }
    }
    if let Some(action) = action {
        query.append_pair("action", action);
    }
    let path = format!("permissions?{}", query.finish());
    in_cloud(root, async |_, credential| {
        cloud::account::call(credential, Method::GET, &path, None).await
    })
}

/// The effect, then what changes when the action destroys something.
fn effect(rule: &Effective) -> Cell {
    let tone = |outcome: &Outcome| match outcome.effect {
        Effect::Allow => Tone::Good,
        Effect::Deny => Tone::Bad,
        Effect::Ask => Tone::Change,
    };
    match &rule.destroying {
        None => Cell::status(rule.outcome.effect.as_str(), tone(&rule.outcome)),
        Some(destroying) => Cell::status(
            format!(
                "{}; {} if it destroys",
                rule.outcome.effect.as_str(),
                destroying.effect.as_str()
            ),
            tone(destroying),
        ),
    }
}

/// One sentence for `outcome`, and its rule.
fn said(action: &str, outcome: &Outcome, when: &str) -> String {
    let asks = match outcome.answers {
        Some(Answerer::Protector) => " someone who can protect the Environment",
        Some(Answerer::You) => " you",
        Some(Answerer::Person) | None => " a person",
    };
    let effect = match outcome.effect {
        Effect::Allow => "is allowed".to_owned(),
        Effect::Deny => "is refused".to_owned(),
        Effect::Ask => format!("asks{asks} first"),
    };
    format!(
        "{action} {effect}{when}. Rule: {} ({}).",
        outcome.rule.id, outcome.rule.source
    )
}

fn heading(answer: &Answer) -> String {
    let who = match (answer.who.kind.as_str(), &answer.who.name) {
        ("token", Some(name)) => format!("Token {}", name.escape_debug()),
        ("agent", _) => "An agent acting as you".to_owned(),
        _ => "You".to_owned(),
    };
    let role = answer.who.role.as_deref().unwrap_or("support");
    let place = match &answer.environment {
        Some(environment) if environment.protected => {
            format!("in {} (Protected)", environment.place)
        }
        Some(environment) => format!("in {}", environment.place),
        None => "in this Organization".to_owned(),
    };
    format!("{who}, as {role}, {place}:")
}

pub(super) fn show(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let answer = ask(root, None)?;
    let mut table = Table::new(["EFFECT", "ACTION", "PLACE", "SOURCE"], "No rules.");
    for rule in &answer.rules {
        table.row([
            effect(rule),
            Cell::from(&rule.action),
            Cell::from(rule.outcome.rule.place.as_deref().unwrap_or("")),
            Cell::from(match &rule.destroying {
                None => format!("{} ({})", rule.outcome.rule.source, rule.outcome.rule.id),
                Some(destroying) => format!(
                    "{} ({}; {} if it destroys)",
                    rule.outcome.rule.source, rule.outcome.rule.id, destroying.rule.id
                ),
            }),
        ]);
    }
    let mut set = Table::new(
        ["ID", "EFFECT", "ACTION", "PLACE", "FOR", "SET BY"],
        "No Organization rules.",
    );
    for place in &answer.protected {
        set.row([
            Cell::from("built-in"),
            Cell::from("protected"),
            Cell::from("deploy, change, remove"),
            Cell::from(place),
            Cell::from(""),
            Cell::from("ployz env protect"),
        ]);
    }
    for rule in &answer.organization_rules {
        set.row([
            Cell::from(&rule.id),
            Cell::from(rule.effect.as_str()),
            Cell::from(&rule.action),
            Cell::from(rule.place.as_deref().unwrap_or("every environment")),
            Cell::from(match (&rule.token, &rule.kind) {
                (Some(token), _) => format!("token {}", token.escape_debug()),
                (None, kind) => kind.as_deref().unwrap_or("everyone").to_owned(),
            }),
            Cell::from(format!(
                "{} on {}",
                rule.set_by.as_deref().unwrap_or("someone who left"),
                rule.set_at.get(..10).unwrap_or(&rule.set_at)
            )),
        ]);
    }
    out.reply(&answer, || {
        ui::note(heading(&answer));
        ui::rows(&table);
        ui::note("Organization rules:");
        ui::rows(&set);
    })
}

#[derive(Deserialize, Serialize)]
struct Set {
    rule: SetRule,
}

#[derive(Deserialize, Serialize)]
struct SetRule {
    id: String,
    effect: Effect,
    action: String,
    place: Option<String>,
    kind: Option<String>,
}

fn set(root: &ArgMatches, effect: Effect, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    if matches.get_one::<String>("as").is_some() {
        return Err(Error::usage(
            "--as only shows a rule's answer; leave it off to set one",
        ));
    }
    let given = |flag: &str| matches.get_one::<String>(flag);
    let body = serde_json::json!({
        "effect": effect.as_str(),
        "action": given("action").expect("action is required"),
        "env": given("env"),
        "project": given("project"),
        "kind": given("for"),
    });
    let answer: Set = in_cloud(root, async |_, credential| {
        cloud::account::call(credential, Method::POST, "permissions", Some(&body)).await
    })?;
    let rule = &answer.rule;
    let place = rule
        .place
        .as_deref()
        .map_or(String::new(), |place| format!(" in {place}"));
    let kind = rule
        .kind
        .as_deref()
        .map_or(String::new(), |kind| format!(" for {kind} logins"));
    let said = match rule.effect {
        Effect::Allow => "now goes ahead without asking",
        Effect::Ask => "now waits for a person's yes",
        Effect::Deny => "is now refused",
    };
    out.done(
        &answer,
        format_args!("{}{place}{kind} {said}.", rule.action),
    )
}

pub(super) fn allow(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    set(root, Effect::Allow, out)
}

pub(super) fn ask_rule(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    set(root, Effect::Ask, out)
}

pub(super) fn deny(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    set(root, Effect::Deny, out)
}

#[derive(Deserialize, Serialize)]
struct Removed {
    removed: String,
}

pub(super) fn rm(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let id = leaf_matches(root)
        .get_one::<String>("id")
        .expect("id is required");
    let path = format!(
        "permissions/{}",
        url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()
    );
    let answer: Removed = in_cloud(root, async |_, credential| {
        cloud::account::call(credential, Method::DELETE, &path, None).await
    })?;
    out.done(&answer, format_args!("Removed rule {}.", answer.removed))
}

#[derive(Debug, Serialize)]
pub(super) struct Decision {
    #[serde(rename = "decision")]
    pub(super) effect: Effect,
    pub(super) reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) organization_rule: Option<String>,
    /// Allowed by a rule someone chose: an Organization rule, or a Config Store this
    /// computer runs. A built-in allow is only the default.
    #[serde(skip)]
    pub(super) chosen: bool,
}

impl Decision {
    pub(super) fn own_store() -> Self {
        Self {
            effect: Effect::Allow,
            reason: "This deploy is allowed: this computer runs its Config Store.".to_owned(),
            rule: None,
            organization_rule: None,
            chosen: true,
        }
    }

    pub(super) fn said(&self) -> String {
        match &self.rule {
            Some(rule) => format!("{} Rule: {rule}.", self.reason),
            None => self.reason.clone(),
        }
    }
}

pub(super) async fn deploy_decision(
    credential: &cloud::account::Credential,
    environment: &ployz_store::EnvironmentSummary,
    destroys: bool,
) -> Result<Decision, cloud::login::LoginError> {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("action", "deploy");
    query.append_pair("env", environment.name.as_str());
    query.append_pair("project", environment.project.as_str());
    let path = format!("permissions?{}", query.finish());
    let answer: Answer = cloud::account::call(credential, Method::GET, &path, None).await?;
    let Some(rule) = answer.rules.into_iter().next() else {
        return Err(cloud::login::LoginError::Reply(
            "Cloud answered no rule for deploy".to_owned(),
        ));
    };
    let outcome = match (rule.destroying, destroys) {
        (Some(destroying), true) => destroying,
        _ => rule.outcome,
    };
    let reason = match (outcome.effect, outcome.reason, outcome.answers) {
        (_, Some(reason), _) => reason,
        (Effect::Allow, None, _) => "This deploy is allowed.".to_owned(),
        (Effect::Deny, None, _) => "This deploy is refused.".to_owned(),
        (Effect::Ask, None, Some(Answerer::Protector)) => {
            "This deploy waits for an owner or admin to approve it.".to_owned()
        }
        (Effect::Ask, None, _) => "This deploy waits for a person to approve it.".to_owned(),
    };
    Ok(Decision {
        effect: outcome.effect,
        reason,
        rule: Some(format!("{} ({})", outcome.rule.id, outcome.rule.source)),
        chosen: outcome.rule.source == "organization",
        organization_rule: (outcome.rule.source == "organization").then_some(outcome.rule.id),
    })
}

/// The answer `check` gives for `rule`, the other answer it notes, and its exit code:
/// none for allow, [`ui::APPROVAL_EXIT`] for ask, [`ui::DENIED_EXIT`] for deny.
fn verdict(
    rule: &Effective,
    destroys: bool,
) -> (&Outcome, Option<(&Outcome, &'static str)>, Option<u8>) {
    let (answered, other) = match (&rule.destroying, destroys) {
        (Some(destroying), true) => (
            destroying,
            Some((&rule.outcome, " when it destroys nothing")),
        ),
        (Some(destroying), false) => (
            &rule.outcome,
            Some((destroying, " when it destroys something")),
        ),
        (None, _) => (&rule.outcome, None),
    };
    let code = match answered.effect {
        Effect::Allow => None,
        Effect::Deny => Some(ui::DENIED_EXIT),
        Effect::Ask => Some(ui::APPROVAL_EXIT),
    };
    (answered, other, code)
}

pub(super) fn check(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let action = matches
        .get_one::<String>("action")
        .expect("action is required");
    let destroys = matches.get_flag("destroys");
    let answer = ask(root, Some(action))?;
    let Some(rule) = answer.rules.first() else {
        return Err(Error::usage("Cloud answered no rule for that action"));
    };
    let (answered, other, code) = verdict(rule, destroys);
    let done = out.reply(&answer, || {
        let mut stdout = ui::stdout();
        let _ = writeln!(stdout, "{}", said(&rule.action, answered, ""));
        if let Some(reason) = &answered.reason {
            let _ = writeln!(stdout, "{reason}");
        }
        if let Some((outcome, when)) = other {
            ui::note(said(&rule.action, outcome, when));
        }
    })?;
    code.map_or(Ok(done), |code| Err(Error::exit(code)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(effect: &str) -> serde_json::Value {
        serde_json::json!({
            "effect": effect, "answers": null, "reason": null,
            "rule": { "id": "r", "action": "deploy", "who": "anyone", "place": null, "source": "built-in" },
        })
    }

    fn row(effect: &str, destroying: Option<&str>) -> Effective {
        let serde_json::Value::Object(mut row) = outcome(effect) else {
            unreachable!("an outcome is an object")
        };
        row.insert("action".to_owned(), "deploy".into());
        row.insert(
            "destroying".to_owned(),
            destroying.map_or(serde_json::Value::Null, outcome),
        );
        serde_json::from_value(row.into()).unwrap()
    }

    fn exits_as(code: &str) -> Option<u8> {
        Some(ui::exit_code(&ployz_core::RpcErrorCode::Unknown(
            code.to_owned(),
        )))
    }

    #[test]
    fn check_exits_as_the_refusal_or_ask_it_predicts() {
        assert_eq!(
            verdict(&row("deny", None), false).2,
            exits_as(ployz_core::FORBIDDEN_CODE)
        );
        assert_eq!(
            verdict(&row("ask", None), false).2,
            exits_as(ployz_core::APPROVAL_REQUIRED_CODE)
        );
        assert_eq!(verdict(&row("allow", None), false).2, None);
    }

    #[test]
    fn destroys_answers_for_the_destroying_change() {
        let agent_deploy = row("ask", Some("deny"));
        assert_eq!(verdict(&agent_deploy, false).2, Some(ui::APPROVAL_EXIT));
        assert_eq!(verdict(&agent_deploy, true).2, Some(ui::DENIED_EXIT));
    }
}
