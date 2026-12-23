//! What a person reads before their key or passkey signs a Patch's Deploy: every field it
//! signs, each value rendered from its typed form, each Sealed value only as a secret, each
//! URL's real host and each secret a change hands to another Service. The CLI prints these
//! lines and the dashboard shows them through WASM, so the two can't say different things.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;
use serde_json::{Value, json};
use ts_rs::TS;
use url::Url;

use super::{Base, Edit, Patch, ServiceChange};
use crate::printable::escaped;
use crate::{
    Ciphertext, EnvPart, EnvValue, PreDeployHook, RequestedServiceSpec, SealedIdentity,
    SealedScope, SealedValue, ServiceId, ServiceName,
};

/// Renders a variable's value as a person reads it.
pub type Secret<'a> = &'a dyn Fn(&EnvValue) -> String;

/// Stands in for a Sealed part while a value is searched for URLs.
const SECRET_MARK: char = '\u{E000}';

/// The Service a line is about: as the Servers run it under its ID, a new one by the name
/// it starts under, or one no Server runs any longer by the name the Patch carries.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(rename = "SignedService")]
pub enum LineService {
    Running { name: String, id: String },
    New { name: String },
    Gone { name: String, id: String },
}

impl fmt::Display for LineService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Running { name, id } => write!(formatter, "{name} ({id})"),
            Self::New { name } => write!(formatter, "{name} (new)"),
            Self::Gone { name, id } => write!(formatter, "{name} (not running) ({id})"),
        }
    }
}

/// One thing a Deploy signs, every string in it escaped so none can move a cursor, reorder
/// the text after it or hide.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(rename = "SignedLine")]
pub enum SignedLine {
    /// A field an edit changes, or a new Service sets when `from` is `None`.
    Field {
        service: LineService,
        field: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from: Option<String>,
        to: String,
    },
    Removed {
        service: LineService,
    },
    /// The Service gets the Sealed values `owner` holds under the identity it now opens.
    Opens {
        service: LineService,
        owner: String,
        keys: Vec<String>,
    },
    /// The Service's Sealed values open under another Environment's identity: that
    /// Environment's secrets, which no line here lists.
    Foreign {
        service: LineService,
    },
    /// The Service holds Shared Sealed values `holder` holds too, under any identity.
    Shares {
        service: LineService,
        holder: String,
        keys: Vec<String>,
    },
}

impl fmt::Display for SignedLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field {
                service,
                field,
                from: Some(from),
                to,
            } => write!(formatter, "{service} {field}: {from} → {to}"),
            Self::Field {
                service,
                field,
                from: None,
                to,
            } => write!(formatter, "{service} {field}: {to}"),
            Self::Removed { service } => write!(formatter, "{service}: removed"),
            Self::Foreign { service } => write!(
                formatter,
                "{service} opens secrets sealed for another Environment"
            ),
            Self::Opens {
                service,
                owner,
                keys,
            } => write!(
                formatter,
                "{service} opens {owner}'s secrets: {}",
                keys.join(", ")
            ),
            Self::Shares {
                service,
                holder,
                keys,
            } => write!(
                formatter,
                "{service} opens shared secrets also held by {holder}: {}",
                keys.join(", ")
            ),
        }
    }
}

/// Every line `patch` makes a Deploy sign: each edit whole, each removal, and each field of
/// a new Service that differs from a plain one, rendered from the typed spec so nothing
/// signed goes unsaid. A Service is named as the Servers in `base` run it under its ID,
/// never by the name the Patch carries. A Sealed value shows only that it is one, and
/// whether this client sealed it, by its [`sealed_digest`] in `sealed_here`.
#[must_use]
pub fn signed_lines(patch: &Patch, base: &Base, sealed_here: &BTreeSet<String>) -> Vec<SignedLine> {
    let secret = |value: &EnvValue| {
        let mut said = rendered(value, &|part| match sealed_here
            .contains(&sealed_digest(&EnvValue::Sealed(part.clone())))
        {
            true => "(secret)".to_owned(),
            false => "(secret, not sealed on this computer)".to_owned(),
        });
        if secret_in_authority(value) {
            said.push_str(" (its host is inside a secret)");
        }
        if rests_on_foreign(value, sealed_here) {
            said.push_str(
                " (where this value goes depends on a secret not sealed on this computer)",
            );
        }
        said
    };
    let field = |service: &LineService, field: String, from: Option<String>, to: String| {
        SignedLine::Field {
            service: service.clone(),
            field,
            from,
            to,
        }
    };
    let mut lines = Vec::new();
    for (id, change) in patch.services() {
        let short = id.as_str().get(..12).unwrap_or(id.as_str()).to_owned();
        let service = (base.services())
            .find(|(running, ..)| running == id)
            .map_or_else(
                || LineService::Gone {
                    name: change.name().to_string(),
                    id: short.clone(),
                },
                |(_, name, _)| LineService::Running {
                    name: name.to_string(),
                    id: short.clone(),
                },
            );
        let edits = match change {
            ServiceChange::Remove { .. } => {
                lines.push(SignedLine::Removed { service });
                continue;
            }
            ServiceChange::Edit { edits, .. } => edits,
        };
        for edit in edits {
            for (path, from, to) in edit_shown(edit, &secret) {
                lines.push(field(&service, path, Some(from), to));
            }
            match edit {
                Edit::Var { to, .. } => lines.extend(shares(&service, to, base)),
                Edit::SealedIdentity(change) => {
                    lines.extend(opens(&service, change.to.as_ref(), base, Some(*id)));
                    lines.extend(foreign(&service, change.to.as_ref(), patch));
                }
                Edit::PreDeploy(change) => {
                    let held = change.to.iter().flat_map(|hook| hook.environment.values());
                    lines.extend(shares(&service, held, base));
                }
                Edit::Image(_)
                | Edit::Command(_)
                | Edit::Entrypoint(_)
                | Edit::Healthcheck(_)
                | Edit::Resources(_)
                | Edit::Restart(_)
                | Edit::StopTimeout(_)
                | Edit::StopSignal(_)
                | Edit::Replicas(_)
                | Edit::Placement(_)
                | Edit::Ports(_)
                | Edit::Update(_)
                | Edit::Config { .. }
                | Edit::ConfigMounts(_) => {}
            }
        }
        let recounts = edits.iter().any(|edit| matches!(edit, Edit::Replicas(_)));
        if let Some(count) = base.disputed_count(id).filter(|_| !recounts) {
            let shown = changed("replicas", &Value::Null, &json!(count), &secret);
            lines.extend(
                (shown.into_iter())
                    .filter(|(path, ..)| path != "replicas.mode.mode")
                    .map(|(path, _, to)| field(&service, path, None, to)),
            );
        }
    }
    for draft in patch.new_services() {
        let service = LineService::New {
            name: draft.name.to_string(),
        };
        // Each file as `config_shown` says it, with hosts from its whole text, never noted
        // again from the shortened text.
        let mut files: BTreeMap<String, String> = (draft.configs().iter().enumerate())
            .map(|(index, config)| {
                let path = format!("configs.{index}.content");
                (path, config_shown(&config.content))
            })
            .collect();
        let plain = json!(plain_draft(&draft.name));
        let mut set = Vec::new();
        differences("", &plain, &with_config_text(draft), &secret, &mut set);
        for (path, _, value) in set {
            let value = files.remove(&path).unwrap_or(value);
            lines.push(field(&service, path, None, value));
        }
        lines.extend(opens(
            &service,
            draft.container.sealed_identity.as_ref(),
            base,
            None,
        ));
        lines.extend(foreign(
            &service,
            draft.container.sealed_identity.as_ref(),
            patch,
        ));
        lines.extend(shares(
            &service,
            variables(&draft.container.environment, draft.pre_deploy.as_ref())
                .map(|(_, value)| value),
            base,
        ));
    }
    let mut said: Vec<SignedLine> = Vec::new();
    for line in lines.into_iter().map(escape) {
        // Two fields can escape to one text, and each still gets its line.
        if matches!(line, SignedLine::Field { .. }) || !said.contains(&line) {
            said.push(line);
        }
    }
    said
}

fn escape(line: SignedLine) -> SignedLine {
    let service = |service: LineService| match service {
        LineService::Running { name, id } => LineService::Running {
            name: escaped(&name),
            id: escaped(&id),
        },
        LineService::New { name } => LineService::New {
            name: escaped(&name),
        },
        LineService::Gone { name, id } => LineService::Gone {
            name: escaped(&name),
            id: escaped(&id),
        },
    };
    let all = |keys: Vec<String>| keys.iter().map(|key| escaped(key)).collect();
    match line {
        SignedLine::Field {
            service: on,
            field,
            from,
            to,
        } => SignedLine::Field {
            service: service(on),
            field: escaped(&field),
            from: from.as_deref().map(escaped),
            to: escaped(&to),
        },
        SignedLine::Removed { service: on } => SignedLine::Removed {
            service: service(on),
        },
        SignedLine::Foreign { service: on } => SignedLine::Foreign {
            service: service(on),
        },
        SignedLine::Opens {
            service: on,
            owner,
            keys,
        } => SignedLine::Opens {
            service: service(on),
            owner: escaped(&owner),
            keys: all(keys),
        },
        SignedLine::Shares {
            service: on,
            holder,
            keys,
        } => SignedLine::Shares {
            service: service(on),
            holder: escaped(&holder),
            keys: all(keys),
        },
    }
}

/// A line per running Service in `base` that holds the same Shared Sealed values as
/// `values`: any identity opens a Shared value, so the change opens those secrets too.
fn shares<'a>(
    service: &LineService,
    values: impl IntoIterator<Item = &'a EnvValue>,
    base: &Base,
) -> Vec<SignedLine> {
    let shared: Vec<&Ciphertext> = (values.into_iter())
        .flat_map(EnvValue::sealed_parts)
        .filter(|part| part.scope == SealedScope::Shared)
        .map(|part| &part.sealed)
        .collect();
    if shared.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (_, name, specs) in base.services() {
        let keys: BTreeSet<&String> = (specs.iter())
            .flat_map(|spec| variables(&spec.container.environment, spec.pre_deploy.as_ref()))
            .filter(|(_, value)| {
                (value.sealed_parts().iter()).any(|part| shared.contains(&&part.sealed))
            })
            .map(|(key, _)| key)
            .collect();
        if !keys.is_empty() {
            lines.push(SignedLine::Shares {
                service: service.clone(),
                holder: name.to_string(),
                keys: keys.into_iter().cloned().collect(),
            });
        }
    }
    lines
}

/// The line saying `identity` belongs to another Environment than the Patch's own.
fn foreign(
    service: &LineService,
    identity: Option<&SealedIdentity>,
    patch: &Patch,
) -> Option<SignedLine> {
    (identity?.environment != patch.namespace().environment_id()).then(|| SignedLine::Foreign {
        service: service.clone(),
    })
}

/// Every variable a Service's spec holds: its container's, then its pre-deploy command's.
fn variables<'a>(
    container: &'a BTreeMap<String, EnvValue>,
    hook: Option<&'a PreDeployHook>,
) -> impl Iterator<Item = (&'a String, &'a EnvValue)> {
    container
        .iter()
        .chain(hook.into_iter().flat_map(|hook| hook.environment.iter()))
}

/// The line saying whose secrets `identity` opens, when a Service in `base` other than
/// `except` holds Sealed values under it.
fn opens(
    service: &LineService,
    identity: Option<&SealedIdentity>,
    base: &Base,
    except: Option<ServiceId>,
) -> Option<SignedLine> {
    let identity = identity?;
    base.services()
        .filter(|(id, ..)| Some(*id) != except)
        .find_map(|(_, name, specs)| {
            let held = specs
                .iter()
                .find(|spec| spec.container.sealed_identity.as_ref() == Some(identity))?;
            let keys = variables(&held.container.environment, held.pre_deploy.as_ref())
                .filter(|(_, value)| value.is_sealed())
                .map(|(key, _)| key.clone())
                .collect();
            Some(SignedLine::Opens {
                service: service.clone(),
                owner: name.to_string(),
                keys,
            })
        })
}

/// Whether where a template value goes rests on a Sealed part sealed somewhere else: one
/// that stands before a literal `@`, `/` or `:` with no literal `scheme://` ahead of it, so
/// it may carry the scheme and host itself, or two or more Sealed parts with any sealed
/// elsewhere. A person can't see inside either.
fn rests_on_foreign(value: &EnvValue, sealed_here: &BTreeSet<String>) -> bool {
    let EnvValue::Template(template) = value else {
        return false;
    };
    let foreign =
        |part: &SealedValue| !sealed_here.contains(&sealed_digest(&EnvValue::Sealed(part.clone())));
    let parts = &template.template;
    let sealed: Vec<&SealedValue> = (parts.iter())
        .filter_map(|part| match part {
            EnvPart::Sealed(sealed) => Some(sealed),
            EnvPart::Text(_) => None,
        })
        .collect();
    if sealed.len() >= 2 && sealed.iter().any(|part| foreign(part)) {
        return true;
    }
    let mut before = String::new();
    for (at, part) in parts.iter().enumerate() {
        match part {
            EnvPart::Text(text) => before.push_str(text),
            EnvPart::Sealed(sealed) if foreign(sealed) && !before.contains("://") => {
                let after = (parts.iter().skip(at + 1)).any(
                    |part| matches!(part, EnvPart::Text(text) if text.contains(['@', '/', ':'])),
                );
                if after {
                    return true;
                }
            }
            EnvPart::Sealed(_) => {}
        }
    }
    false
}

/// What identifies a Sealed value a client sealed: the digest of its JSON.
#[must_use]
pub fn sealed_digest(value: &EnvValue) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(
        serde_json::to_vec(value).expect("a value is JSON"),
    ))
}

/// `draft` as JSON with each config file's bytes as the text [`config_shown`] makes of them,
/// so a file reads as one line, never one line per byte.
fn with_config_text(draft: &RequestedServiceSpec) -> Value {
    let mut value = json!(draft);
    if let Some(configs) = value.get_mut("configs").and_then(Value::as_array_mut) {
        for (config, spec) in configs.iter_mut().zip(draft.configs()) {
            if let Some(content) = config.get_mut("content") {
                *content = Value::String(config_shown(&spec.content));
            }
        }
    }
    value
}

/// A Service named `name` with nothing set but its defaults.
fn plain_draft(name: &ServiceName) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "", "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
    }))
    .expect("a minimal Service spec")
}

/// `value` as a person reads it: its text, with each Sealed part shown as `secret` says.
#[must_use]
pub fn rendered(value: &EnvValue, secret: &dyn Fn(&SealedValue) -> String) -> String {
    match value {
        EnvValue::Text(text) => text.clone(),
        EnvValue::Sealed(part) => secret(part),
        EnvValue::Template(template) => (template.template.iter())
            .map(|part| match part {
                EnvPart::Text(text) => text.clone(),
                EnvPart::Sealed(part) => secret(part),
            })
            .collect(),
    }
}

/// A variable as `secret` renders it, with the host of each URL in its raw text named.
#[must_use]
pub fn said(value: &EnvValue, secret: Secret<'_>) -> String {
    let raw = rendered(value, &|_| SECRET_MARK.to_string());
    let plain = match value {
        EnvValue::Text(text) if text.contains("(secret") => " (plain text)",
        EnvValue::Text(_) | EnvValue::Sealed(_) | EnvValue::Template(_) => "",
    };
    format!("{}{plain}{}", secret(value), host_note(&raw))
}

/// A variable's change as a person reads it. Two secrets read alike, so a changed one says so.
fn variable_change(
    from: Option<&EnvValue>,
    to: Option<&EnvValue>,
    secret: Secret<'_>,
) -> (String, String) {
    let say = |value: Option<&EnvValue>| value.map_or_else(unset, |value| said(value, secret));
    let sealed = |value: Option<&EnvValue>| -> Vec<SealedValue> {
        (value.into_iter().flat_map(EnvValue::sealed_parts).cloned()).collect()
    };
    let (was, now) = (sealed(from), sealed(to));
    let changed = !was.is_empty() && !now.is_empty() && was != now;
    let note = if changed { " (secret changed)" } else { "" };
    (say(from), format!("{}{note}", say(to)))
}

fn unset() -> String {
    "-".to_owned()
}

/// `value` when a person reads it as one: any string as itself and a list of strings as one
/// shell line. `None` for a value of parts, an empty one and nothing.
fn whole(value: &Value) -> Option<String> {
    match value {
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        Value::String(text) => Some(format!("{text}{}", host_note(text))),
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_string) => {
            let words: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            // Each host from its element as an app gets it, never from the quoted line.
            let notes: String = words.iter().map(|word| host_note(word)).collect();
            Some(format!("{}{notes}", shell_words::join(&words)))
        }
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// The parts of a value [`whole`] doesn't read as one, by key or place.
fn parts(value: &Value) -> BTreeMap<String, &Value> {
    match value {
        Value::Object(fields) => (fields.iter())
            .map(|(key, value)| (key.clone(), value))
            .collect(),
        Value::Array(items) if whole(value).is_none() => (items.iter().enumerate())
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            BTreeMap::new()
        }
    }
}

/// Adds to `into` each part of `from` and `to` that differs, as `(path, from, to)`: a
/// variable of an `environment` map through `secret`, and no value as JSON text. It compares
/// the values and only then says them, so two that differ give a line however alike they read.
fn differences(
    path: &str,
    from: &Value,
    to: &Value,
    secret: Secret<'_>,
    into: &mut Vec<(String, String, String)>,
) {
    if from == to {
        return;
    }
    let before = into.len();
    let (was, now) = (parts(from), parts(to));
    let environment = path == "environment" || path.ends_with(".environment");
    let one_sided = from.is_object() != to.is_object();
    let empty = |value: &Value| whole(value).is_none() && parts(value).is_empty();
    for key in was.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
        let part = |parts: &BTreeMap<String, &Value>| {
            parts.get(key).copied().unwrap_or(&Value::Null).clone()
        };
        let (was, now) = (part(&was), part(&now));
        // What an added or dropped object leaves empty is unset, as its other lines imply.
        if one_sided && empty(&was) && empty(&now) {
            continue;
        }
        let at = match path.is_empty() {
            true => key.clone(),
            false => format!("{path}.{key}"),
        };
        if environment && was != now {
            let variable = |value: &Value| serde_json::from_value::<EnvValue>(value.clone()).ok();
            let (from, to) = (variable(&was), variable(&now));
            let (from, to) = variable_change(from.as_ref(), to.as_ref(), secret);
            into.push((at, from, to));
        } else {
            differences(&at, &was, &now, secret, into);
        }
    }
    let (was, now) = (whole(from), whole(to));
    if was.is_some() || now.is_some() {
        let say = |said: Option<String>| said.unwrap_or_else(unset);
        into.push((path.to_owned(), say(was), say(now)));
    } else if into.len() == before {
        let say = |value: &Value| match value.is_null() {
            true => unset(),
            false => "(empty)".to_owned(),
        };
        into.push((path.to_owned(), say(from), say(to)));
    }
}

/// Each part of `field` that differs between `from` and `to`, as `(path, from, to)`, one
/// that reads the same on both sides said to have changed.
#[must_use]
pub fn changed(
    field: &str,
    from: &Value,
    to: &Value,
    secret: Secret<'_>,
) -> Vec<(String, String, String)> {
    let mut lines = Vec::new();
    differences(field, from, to, secret, &mut lines);
    for (_, from, to) in &mut lines {
        if escaped(from) == escaped(to) {
            to.push_str(" (changed)");
        }
    }
    lines
}

/// `content`'s size as a person reads it; the digest beside it names every byte.
fn size(content: &[u8]) -> crate::Bytes {
    crate::Bytes(u64::try_from(content.len()).unwrap_or(u64::MAX))
}

/// One config file a Patch stages, whole, as a person reads it before signing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct StagedFile {
    /// The Service, by the name its Servers run it under when they do.
    pub service: String,
    pub name: String,
    /// Each line escaped, with a carriage return as `\u{d}` and a missing final newline noted,
    /// or one line naming the size of binary content.
    pub lines: Vec<String>,
}

/// Every config file `patch` writes, each in full: the signed lines show a long file's ends,
/// and these are the lines between.
#[must_use]
pub fn staged_files(patch: &Patch, base: &Base) -> Vec<StagedFile> {
    let file = |service: &str, name: &str, content: &[u8]| StagedFile {
        service: escaped(service),
        name: escaped(name),
        lines: std::str::from_utf8(content).map_or_else(
            |_| vec![format!("{} of binary", size(content))],
            |text| {
                // Split on line feeds alone, so a carriage return shows as its escape, and say
                // so when the last line has no newline, as diff does.
                let body = text.strip_suffix('\n');
                let mut lines: Vec<String> = match body.unwrap_or(text) {
                    "" if body.is_some() => vec![String::new()],
                    "" => Vec::new(),
                    content => content.split('\n').map(escaped).collect(),
                };
                if body.is_none() && !text.is_empty() {
                    lines.push("\\ No newline at end of file".to_owned());
                }
                lines
            },
        ),
    };
    let mut files = Vec::new();
    for (id, change) in patch.services() {
        let ServiceChange::Edit { edits, .. } = change else {
            continue;
        };
        let service = (base.services())
            .find(|(running, ..)| running == id)
            .map_or_else(
                || change.name().to_string(),
                |(_, name, _)| name.to_string(),
            );
        for edit in edits {
            if let Edit::Config {
                name,
                to: Some(content),
                ..
            } = edit
            {
                files.push(file(&service, name, content));
            }
        }
    }
    for draft in patch.new_services() {
        for config in draft.configs() {
            files.push(file(draft.name.as_str(), &config.name, &config.content));
        }
    }
    files
}

/// The setting `edit` changes, as a person names it: `env.KEY` for a variable.
#[must_use]
pub fn setting_of(edit: &Edit) -> String {
    match edit {
        Edit::Var { key, .. } => format!("env.{key}"),
        Edit::Config { name, .. } => format!("configs.{name}"),
        Edit::ConfigMounts(_) => "container.config_mounts".to_owned(),
        Edit::Image(_)
        | Edit::Command(_)
        | Edit::Entrypoint(_)
        | Edit::SealedIdentity(_)
        | Edit::Healthcheck(_)
        | Edit::Resources(_)
        | Edit::Restart(_)
        | Edit::StopTimeout(_)
        | Edit::StopSignal(_)
        | Edit::Replicas(_)
        | Edit::Placement(_)
        | Edit::Ports(_)
        | Edit::PreDeploy(_)
        | Edit::Update(_) => edit.field().to_string(),
    }
}

/// `edit` part by part, as `(path, from, to)` a person reads, each variable through `secret`
/// and no value as JSON text.
#[must_use]
pub fn edit_shown(edit: &Edit, secret: Secret<'_>) -> Vec<(String, String, String)> {
    let setting = setting_of(edit);
    let pair = |from: Value, to: Value| changed(&setting, &from, &to, secret);
    match edit {
        Edit::Var { from, to, .. } => {
            if from == to {
                return Vec::new();
            }
            let (from, to) = variable_change(from.as_ref(), to.as_ref(), secret);
            vec![(setting.clone(), from, to)]
        }
        Edit::Image(change) => pair(json!(change.from), json!(change.to)),
        Edit::Command(change) | Edit::Entrypoint(change) => {
            pair(json!(change.from), json!(change.to))
        }
        Edit::SealedIdentity(change) => pair(json!(change.from), json!(change.to)),
        Edit::Healthcheck(change) => pair(json!(change.from), json!(change.to)),
        Edit::Resources(change) => pair(json!(change.from), json!(change.to)),
        Edit::Restart(change) => pair(json!(change.from), json!(change.to)),
        Edit::StopTimeout(change) => pair(json!(change.from), json!(change.to)),
        Edit::StopSignal(change) => pair(json!(change.from), json!(change.to)),
        Edit::Replicas(change) => pair(json!(change.from), json!(change.to)),
        Edit::Placement(change) => pair(json!(change.from), json!(change.to)),
        Edit::Ports(change) => pair(json!(change.from), json!(change.to)),
        Edit::PreDeploy(change) => pair(json!(change.from), json!(change.to)),
        Edit::Update(change) => pair(json!(change.from), json!(change.to)),
        Edit::Config { from, to, .. } => {
            let say = |content: &Option<Vec<u8>>| {
                content
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), config_shown)
            };
            vec![(setting.clone(), say(from), say(to))]
        }
        Edit::ConfigMounts(change) => pair(json!(change.from), json!(change.to)),
    }
}

/// How many lines of a config file a person reads at each end before the rest is summed.
const CONFIG_ENDS: usize = 3;
/// How many characters of one line of a config file a person reads.
const CONFIG_LINE_CHARS: usize = 200;

/// A config file's content as a person reads it before signing: its size and digest, which
/// name every byte, then its text, whole when short, else its first and last lines, joined by
/// ` ⏎ `, then the host of every URL anywhere in it. Binary content shows only its size and
/// digest.
#[must_use]
pub fn config_shown(content: &[u8]) -> String {
    use sha2::Digest as _;
    let digest = hex::encode(sha2::Sha256::digest(content));
    let short = digest.get(..12).unwrap_or(&digest);
    let Ok(text) = std::str::from_utf8(content) else {
        return format!("{} of binary, sha256 {short}", size(content));
    };
    let lines: Vec<&str> = text.lines().collect();
    let said = |lines: &[&str]| {
        (lines.iter())
            .map(|line| match line.char_indices().nth(CONFIG_LINE_CHARS) {
                Some((cut, _)) => format!(
                    "{}… ({} more characters)",
                    line.get(..cut).unwrap_or_default(),
                    line.chars().count() - CONFIG_LINE_CHARS
                ),
                None => (*line).to_owned(),
            })
            .collect::<Vec<_>>()
            .join(" ⏎ ")
    };
    let body = match lines.len() {
        0 => "empty".to_owned(),
        count if count <= CONFIG_ENDS * 2 => said(&lines),
        count => format!(
            "{} ⏎ … {} more {} … ⏎ {}",
            said(lines.get(..CONFIG_ENDS).unwrap_or_default()),
            count - CONFIG_ENDS * 2,
            if count - CONFIG_ENDS * 2 == 1 {
                "line"
            } else {
                "lines"
            },
            said(lines.get(count - CONFIG_ENDS..).unwrap_or_default()),
        ),
    };
    // Hosts from the whole file, line by line, never from what shows: the elided middle and a
    // clipped line's cut can each hide or change a URL's host.
    let hosts = host_note(&lines.join(" ⏎ "));
    format!("{}, sha256 {short}: {body}{hosts}", size(content))
}

/// ` (host: a, b)` naming the host of every URL in `text`, as the WHATWG URL parser the
/// `url` crate implements resolves it once tab, LF and CR are dropped the way it and
/// browsers drop them; empty without one. Masking shows a URL's text after its last `@` as
/// if it were the host, so every URL's real host stands beside it, never its user info.
#[must_use]
pub fn host_note(text: &str) -> String {
    let hosts: Vec<String> = urls(&stripped(text))
        .iter()
        .filter_map(|candidate| {
            let url = Url::parse(candidate).ok()?;
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
        })
        .collect();
    match hosts.is_empty() {
        true => String::new(),
        false => format!(" (host: {})", hosts.join(", ")),
    }
}

/// Whether a Sealed part of `value` falls in the authority of one of its URLs, where it
/// can name the host itself.
#[must_use]
pub fn secret_in_authority(value: &EnvValue) -> bool {
    let EnvValue::Template(template) = value else {
        return false;
    };
    let probe: String = (template.template.iter())
        .map(|part| match part {
            EnvPart::Text(text) => text.clone(),
            EnvPart::Sealed(_) => SECRET_MARK.to_string(),
        })
        .collect();
    urls(&stripped(&probe)).iter().any(|candidate| {
        let Some((_, rest)) = candidate.split_once(':') else {
            return false;
        };
        let rest = rest.trim_start_matches(['/', '\\']);
        let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
        rest.get(..end)
            .is_some_and(|authority| authority.contains(SECRET_MARK))
    })
}

fn stripped(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

/// Each URL in `text`: from a scheme's first letter, where no scheme character comes
/// before it, to the next space. A `scheme:` counts as a URL when a slash follows it or
/// the scheme is one a URL parser reads without slashes.
fn urls(text: &str) -> Vec<&str> {
    const SPECIAL: [&str; 6] = ["http", "https", "ws", "wss", "ftp", "file"];
    let scheme_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let mut found = Vec::new();
    let mut previous = None;
    for (at, c) in text.char_indices() {
        let starts = c.is_ascii_alphabetic() && !previous.is_some_and(scheme_char);
        previous = Some(c);
        if !starts {
            continue;
        }
        let rest = text.get(at..).unwrap_or_default();
        let scheme_end = rest.find(|c: char| !scheme_char(c)).unwrap_or(rest.len());
        let (scheme, after) = rest.split_at(scheme_end);
        let Some(after) = after.strip_prefix(':') else {
            continue;
        };
        let special = SPECIAL.iter().any(|name| scheme.eq_ignore_ascii_case(name));
        if !special && !after.starts_with(['/', '\\']) {
            continue;
        }
        let end = rest.find(' ').unwrap_or(rest.len());
        if let Some(url) = rest.get(..end) {
            found.push(url);
        }
    }
    found
}

#[cfg(test)]
#[path = "confirm_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "confirm_every_field_tests.rs"]
mod every_field_tests;
