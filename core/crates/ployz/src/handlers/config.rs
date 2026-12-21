//! `ployz get`, `set` and `unset`: read a Service's Settings as the Servers run them with
//! the staged changes on top, and stage new values. Nothing reaches a Server until
//! `ployz deploy`.
//!
//! A secret's value comes only from stdin or a hidden prompt (`--secret`), is sealed to
//! the Cluster's key before it is staged, and reads back as `{"secret": true}`.

use clap::{ArgAction, ArgMatches, Command};
use ployz_core::Hint;
use ployz_core::patch::{Base, Patch, ServiceChange};
use ployz_core::{RequestedServiceSpec, ServiceId, ServiceName};
use serde::Serialize;
use serde_json::{Value, json};

use super::authoring::{Authoring, Typed};
use super::place::scoped;
use super::setting::{self, Address, Setting};
use super::{Error, leaf_matches, runtime};
use crate::cli::{base, positional, switch};
use crate::ui::{self, Answer, Done, Fields, Table};

pub(super) fn get_command(command: Command) -> Command {
    scoped(base(
        command,
        "Show Services as the Servers run them, with staged changes on top",
    ))
    .arg(positional("path", false).help("SERVICE, SERVICE.SETTING or SERVICE.env.KEY"))
    .arg(super::unavailable::unbuilt_switch("all"))
}

pub(super) fn set_command(command: Command) -> Command {
    scoped(base(command, "Stage Setting values; ployz deploy ships them"))
        .arg(
            positional("assignment", true)
                .action(ArgAction::Append)
                .value_name("PATH=VALUE")
                .help("For example web.image=nginx:1.29-alpine, web.replicas=3, web.command='npm start' or web.env.LOG_LEVEL=info; with --secret, only web.env.KEY"),
        )
        .arg(switch("secret", None).help(
            "Seal the variable's value, read from stdin or a hidden prompt, to the Cluster's key",
        ))
        .args(UNBUILT_SET.map(|(id, value)| match value {
            Some(value) => super::unavailable::unbuilt_value(id, value),
            None => super::unavailable::unbuilt_switch(id),
        }))
}

const UNBUILT_SET: [(&str, Option<&str>); 5] = [
    ("patch", Some("JSON")),
    ("from-env-file", Some("FILE")),
    ("username", Some("NAME")),
    ("rename", Some("NAME")),
    ("update-references", None),
];

pub(super) fn unset_command(command: Command) -> Command {
    scoped(base(
        command,
        "Stage removing a variable, or a start command or entrypoint back to the image's",
    ))
    .arg(
        positional("path", true)
            .action(ArgAction::Append)
            .help("SERVICE.env.KEY, SERVICE.command or SERVICE.entrypoint"),
    )
}

pub(super) fn update_command(command: Command) -> Command {
    scoped(crate::cli::base(
        command,
        "Deploy the newest image of each tag the Services run, leaving staged changes staged",
    ))
    .arg(
        positional("service", false)
            .action(ArgAction::Append)
            .help("Update only these Services, by name or Service ID [default: every Service]"),
    )
    .arg(
        crate::cli::switch("plan", None)
            .visible_alias("dry-run")
            .help("Show what would deploy, step by step; change nothing"),
    )
}

/// One Service as `get` shows it: the spec it runs with the staged changes landed.
#[derive(Serialize)]
struct Shown {
    name: ServiceName,
    /// `None` for a draft no Server runs yet.
    service_id: Option<ServiceId>,
    staged: Option<Staged>,
    settings: serde_json::Map<String, Value>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Staged {
    Edit,
    Remove,
    New,
}

impl Staged {
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Edit => "changed",
            Self::Remove => "removing",
            Self::New => "new",
        }
    }
}

pub(super) fn get(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["all"])?;
    let typed = leaf_matches(root).get_one::<String>("path").cloned();
    let address = typed.as_deref().map(Address::parse).transpose()?;
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let patch = authoring.staged().await?;
        let shown = shown(&authoring.base(), &patch);
        let gaps = authoring.gaps();
        let Some(address) = address else {
            let mut table = Table::new(
                ["SERVICE", "IMAGE", "REPLICAS", "STAGED"],
                format!("Nothing runs or is staged in {} yet.", authoring.namespace),
            );
            for service in &shown {
                table.row([
                    service.name.to_string(),
                    text(service.settings.get("image").unwrap_or(&Value::Null)),
                    text(service.settings.get("replicas").unwrap_or(&Value::Null)),
                    service.staged.map_or("", Staged::word).to_owned(),
                ]);
            }
            return Ok(out.fanout("services", &shown, &gaps, || ui::rows(&table))?);
        };
        let service = find(&shown, &address.service).ok_or_else(|| {
            Error::not_found(format!(
                "No Service {} runs or is staged in {}.",
                address.service, authoring.namespace
            ))
            .hint(Hint::Inspect("ployz get".into()))
        })?;
        match &address.setting {
            None => {
                let mut fields = Fields::new();
                for (key, value) in &service.settings {
                    fields.push(ui::escaped(key), text(value));
                }
                Ok(out.fanout("service", service, &gaps, || ui::record(&fields))?)
            }
            Some(setting) => {
                let key = setting.to_string();
                let value = service.settings.get(&key).cloned().unwrap_or(Value::Null);
                Ok(out.fanout("value", &value, &gaps, || ui::stream(text(&value)))?)
            }
        }
    })
}

/// One Service the Environment runs or stages, with the changes staged for it landed.
pub(super) struct Current {
    pub(super) name: ServiceName,
    /// `None` for a draft no Server runs yet.
    pub(super) service_id: Option<ServiceId>,
    pub(super) staged: Option<Staged>,
    /// Its first copy's spec.
    pub(super) spec: RequestedServiceSpec,
}

/// Every Service in the Environment, each with the changes staged for it landed where
/// they still land, by name.
pub(super) fn current(base: &Base, patch: &Patch) -> Vec<Current> {
    let mut current: Vec<Current> = base
        .services()
        .filter_map(|(id, name, specs)| {
            let mut spec = specs.first()?.to_requested();
            let staged = match patch.services().get(&id) {
                None => None,
                Some(ServiceChange::Remove { .. }) => Some(Staged::Remove),
                Some(ServiceChange::Edit { edits, .. }) => {
                    // A moved base shows as what runs; diff names the conflict.
                    let _ = ployz_core::patch::land_edits(edits, &mut spec);
                    Some(Staged::Edit)
                }
            };
            Some(Current {
                name: name.clone(),
                service_id: Some(id),
                staged,
                spec,
            })
        })
        .collect();
    current.extend(patch.new_services().iter().map(|draft| Current {
        name: draft.name.clone(),
        service_id: None,
        staged: Some(Staged::New),
        spec: draft.clone(),
    }));
    current.sort_by(|left, right| left.name.cmp(&right.name));
    current
}

fn shown(base: &Base, patch: &Patch) -> Vec<Shown> {
    current(base, patch)
        .into_iter()
        .map(|service| Shown {
            settings: settings(&service.spec),
            name: service.name,
            service_id: service.service_id,
            staged: service.staged,
        })
        .collect()
}

fn find<'a>(shown: &'a [Shown], typed: &str) -> Option<&'a Shown> {
    (shown.iter())
        .find(|service| service.service_id.is_some_and(|id| id.as_str() == typed))
        .or_else(|| shown.iter().find(|service| service.name.as_str() == typed))
}

fn settings(spec: &RequestedServiceSpec) -> serde_json::Map<String, Value> {
    setting::every(spec)
        .into_iter()
        .map(|(setting, value)| (setting.to_string(), value))
        .collect()
}

/// A Setting's value as a person reads it, escaped: staged text can hold escapes that move
/// the cursor or fake a line.
fn text(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Null => "-".into(),
        Value::Array(words) => shell_words::join(words.iter().filter_map(Value::as_str)),
        Value::Object(_) => "(secret)".into(),
        other @ (Value::Bool(_) | Value::Number(_)) => other.to_string(),
    };
    ui::escaped(&text)
}

pub(super) fn set(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &UNBUILT_SET.map(|(id, _)| id))?;
    let matches = leaf_matches(root);
    let assignments: Vec<String> = matches
        .get_many::<String>("assignment")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let staged = if matches.get_flag("secret") {
        let [path] = &assignments[..] else {
            return Err(Error::usage(
                "--secret seals one variable at a time, named as web.env.KEY.",
            ));
        };
        if path.contains('=') {
            return Err(Error::usage(
                "A secret's value never goes on the command line; pass web.env.KEY alone and the value on stdin.",
            ));
        }
        let address = Address::parse(path)?;
        let plaintext = secret(path)?;
        vec![(address, Typed::Secret(plaintext))]
    } else {
        assignments
            .iter()
            .map(|assignment| {
                let (path, value) = assignment.split_once('=').ok_or_else(|| {
                    Error::usage(format!(
                        "{assignment} needs a value, as in {assignment}=VALUE."
                    ))
                })?;
                Ok((Address::parse(path)?, Typed::Text(value.to_owned())))
            })
            .collect::<Result<_, Error>>()?
    };
    stage(root, out, staged)
}

pub(super) fn unset(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let staged = leaf_matches(root)
        .get_many::<String>("path")
        .into_iter()
        .flatten()
        .map(|path| Ok((Address::parse(path)?, Typed::Unset)))
        .collect::<Result<_, Error>>()?;
    stage(root, out, staged)
}

fn stage(root: &ArgMatches, out: Answer, staged: Vec<(Address, Typed)>) -> Result<Done, Error> {
    let mut paths = Vec::new();
    for (address, _) in &staged {
        let Some(setting) = &address.setting else {
            return Err(Error::usage(format!(
                "Name a Setting of {}, as in {}.image.",
                address.service, address.service
            )));
        };
        paths.push(format!("{}.{setting}", address.service));
    }
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        if staged.iter().any(|(_, typed)| matches!(typed, Typed::Secret(_))) {
            authoring.trust_sealing(root).await?;
        }
        let base = authoring.base();
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                for (address, typed) in &staged {
                    let named = authoring.named(&base, patch, &address.service)?;
                    let setting: &Setting = address.setting.as_ref().expect("checked above");
                    authoring.stage(patch, named, setting, typed.clone())?;
                }
                Ok::<_, Error>(())
            })
            .await?;
        let namespace = &authoring.namespace;
        Ok(out.done(
            &json!({ "namespace": namespace, "staged": paths, "proposed": authoring.staging.proposes() }),
            authoring.said_staged(&paths.join(", ")),
        )?)
    })
}

/// A secret's value: stdin when something pipes it, else a hidden prompt.
fn secret(path: &str) -> Result<String, Error> {
    let stdin = std::io::stdin();
    if !ui::stdin_is_terminal() {
        let bytes = super::read_bounded(stdin.lock(), 64 * 1024)?
            .ok_or_else(|| Error::usage("A secret is at most 64 KiB."))?;
        let text = String::from_utf8(bytes).map_err(|_| Error::usage("A secret is UTF-8 text."))?;
        let text = text.strip_suffix('\n').unwrap_or(&text);
        let text = text.strip_suffix('\r').unwrap_or(text);
        if text.is_empty() {
            return Err(Error::secret_required(format!(
                "Nothing came on stdin for {path}; pipe the value in."
            )));
        }
        return Ok(text.to_owned());
    }
    ui::secret(
        &format!("Value for {path}"),
        |unasked| Error::secret_required(format!("{path} needs its value on stdin ({unasked}).")),
        "Nothing was staged.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::ResolvedServiceSpec;
    use ployz_core::patch::{Change, Edit};

    fn running(name: &str, id: &str) -> ResolvedServiceSpec {
        serde_json::from_value(json!({
            "service_id": id,
            "name": name,
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx:1.28-alpine", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
        }))
        .unwrap()
    }

    #[test]
    #[expect(clippy::indexing_slicing, reason = "fixture assertions")]
    fn get_shows_staged_values_and_drafts_beside_what_runs() {
        let web = running("web", "0123456789abcdef0123456789abcdef");
        let base = Base::of([&web], true);
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        patch.stage(
            web.service_id,
            web.name.clone(),
            Edit::Image(Change {
                from: "nginx:1.28-alpine".into(),
                to: "nginx:1.29-alpine".into(),
            }),
        );
        let mut api = web.to_requested();
        api.name = ServiceName::parse("api").unwrap();
        patch.put_new(api);

        let shown = shown(&base, &patch);

        let names: Vec<_> = shown.iter().map(|service| service.name.as_str()).collect();
        assert_eq!(names, ["api", "web"]);
        assert_eq!(shown[1].settings["image"], "nginx:1.29-alpine");
        assert!(matches!(shown[0].staged, Some(Staged::New)));
        assert!(shown[0].service_id.is_none());
    }
}
