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

/// The exit code when the action asks someone first.
const ASKS_EXIT: u8 = 4;
/// The exit code when the action is refused.
const REFUSED_EXIT: u8 = 3;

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
                .help("agent for an agent acting as you, or a token's ID from ployz token ls"),
        )
        .subcommand_required(false)
        .after_help(
            "Examples:\n  ployz permissions --env production\n  ployz permissions --as agent --env production\n  ployz permissions check deploy --env production",
        )
}

pub(super) fn check_command(command: Command) -> Command {
    command
        .about("Answer one action without running it: exit 0 when allowed, 4 when it asks first, 3 when refused")
        .arg(positional("action", true).help("An action from ployz permissions, e.g. deploy or servers:remove"))
        .arg(switch("destroys", None).help("Answer for a change that destroys something, such as a deploy that drops a service"))
}

#[derive(Deserialize, Serialize)]
struct Answer {
    #[serde(rename = "as")]
    who: Who,
    environment: Option<Environment>,
    rules: Vec<Effective>,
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

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Effect {
    Allow,
    Ask,
    Deny,
}

impl Effect {
    fn as_str(self) -> &'static str {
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

pub(super) fn show(root: &ArgMatches) -> Result<(), Error> {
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
    ui::finish(&answer, || {
        ui::note(heading(&answer));
        ui::rows(&table);
    })
}

pub(super) fn check(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let action = matches
        .get_one::<String>("action")
        .expect("action is required");
    let destroys = matches.get_flag("destroys");
    let answer = ask(root, Some(action))?;
    let Some(rule) = answer.rules.first() else {
        return Err(Error::usage("Cloud answered no rule for that action"));
    };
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
        Effect::Deny => Some(REFUSED_EXIT),
        Effect::Ask => Some(ASKS_EXIT),
    };
    ui::finish(&answer, || {
        let mut stdout = ui::stdout();
        let _ = writeln!(stdout, "{}", said(&rule.action, answered, ""));
        if let Some(reason) = &answered.reason {
            let _ = writeln!(stdout, "{reason}");
        }
        if let Some((outcome, when)) = other {
            ui::note(said(&rule.action, outcome, when));
        }
    })?;
    code.map_or(Ok(()), |code| Err(Error::exit(code)))
}
