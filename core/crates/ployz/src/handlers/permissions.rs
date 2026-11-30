//! `ployz permissions`: what Cloud's rules let you, an agent acting as you, or a token
//! you can see do. Cloud evaluates every rule; this only shows its answer.

use std::io::Write as _;

use clap::{ArgMatches, Command};
use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::{Error, account::in_cloud, leaf_matches};
use crate::cli::{positional, value};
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
enum When {
    Always,
    Destroys,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Answerer {
    Person,
    Protector,
}

#[derive(Deserialize, Serialize)]
struct Effective {
    action: String,
    effect: Effect,
    when: When,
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

/// What the effect reads as: an ask or refusal that holds only when the action destroys something says so.
fn effect(rule: &Effective) -> Cell {
    let tone = match rule.effect {
        Effect::Allow => Tone::Good,
        Effect::Deny => Tone::Bad,
        Effect::Ask => Tone::Change,
    };
    let shown = match rule.when {
        When::Destroys => format!("{} if it destroys", rule.effect.as_str()),
        When::Always => rule.effect.as_str().to_owned(),
    };
    Cell::status(shown, tone)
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
            Cell::from(rule.rule.place.as_deref().unwrap_or("")),
            Cell::from(format!("{} ({})", rule.rule.source, rule.rule.id)),
        ]);
    }
    ui::finish(&answer, || {
        ui::note(heading(&answer));
        ui::rows(&table);
    })
}

pub(super) fn check(root: &ArgMatches) -> Result<(), Error> {
    let action = leaf_matches(root)
        .get_one::<String>("action")
        .expect("action is required");
    let answer = ask(root, Some(action))?;
    let Some(rule) = answer.rules.first() else {
        return Err(Error::usage("Cloud answered no rule for that action"));
    };
    let code = match rule.effect {
        Effect::Allow => None,
        Effect::Deny => Some(REFUSED_EXIT),
        Effect::Ask => Some(ASKS_EXIT),
    };
    let asks = match rule.answers {
        Some(Answerer::Protector) => " someone who can protect the Environment",
        Some(Answerer::Person) => " a person",
        None => "",
    };
    ui::finish(&answer, || {
        let said = match rule.effect {
            Effect::Allow => format!("{} is allowed", rule.action),
            Effect::Deny => format!("{} is refused", rule.action),
            Effect::Ask => format!("{} asks{asks} first", rule.action),
        };
        let when = match rule.when {
            When::Destroys => " when it destroys something",
            When::Always => "",
        };
        let mut stdout = ui::stdout();
        let _ = writeln!(
            stdout,
            "{said}{when}. Rule: {} ({}).",
            rule.rule.id, rule.rule.source
        );
        if let Some(reason) = &rule.reason {
            let _ = writeln!(stdout, "{reason}");
        }
    })?;
    code.map_or(Ok(()), |code| Err(Error::exit(code)))
}
