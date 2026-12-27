//! What a person reads before their key or passkey signs a Patch's Deploy: every field it
//! signs, each value rendered from its typed form, each Sealed value only as a secret, each
//! URL's real host and each secret a change hands to another Service. The CLI prints these
//! lines and the dashboard shows them through WASM, so the two can't say different things.

mod hosts;
mod secrets;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;
use serde_json::{Value, json};
use ts_rs::TS;

use self::hosts::hosts;
pub use self::hosts::{HiddenHost, Said};
use self::secrets::Services;
use super::{Base, Edit, Patch, ServiceChange};
use crate::printable::escaped;
use crate::{
    EnvPart, EnvValue, PortPublication, RequestedServiceSpec, SealedValue, ServiceId, ServiceMode,
    ServiceName,
};

/// Renders a variable's value as a person reads it.
pub type Secret<'a> = &'a dyn Fn(&EnvValue) -> String;

/// One part of a setting that differs: its path, and each side.
pub type Leaf = (String, Said, Said);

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
        /// Why a host `to` reaches can't be read.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        hidden_host: Option<HiddenHost>,
    },
    Removed {
        service: LineService,
    },
    /// The Service and `owner` have one identity from now on, so each opens what is sealed
    /// for the other: `keys`, none when `owner` holds no secret yet.
    Opens {
        service: LineService,
        owner: String,
        keys: Vec<String>,
    },
    /// The Service gets the named Sealed values of `owner`, as a reference to them does.
    Reads {
        service: LineService,
        owner: String,
        keys: Vec<String>,
    },
    /// The Service's Sealed values open under another Environment's identity: `keys`, and
    /// any other of that Environment's secrets.
    Foreign {
        service: LineService,
        keys: Vec<String>,
    },
    /// The Service holds Shared Sealed values `holder` holds too, under any identity.
    Shares {
        service: LineService,
        holder: String,
        keys: Vec<String>,
    },
    /// The Service gets Sealed values of a Service no Server lists or, when `shared`,
    /// Shared ones no listed Service holds. When `unanswered`, a Service on a Server that
    /// didn't answer may.
    Unlisted {
        service: LineService,
        shared: bool,
        unanswered: bool,
        keys: Vec<String>,
    },
    /// The Service had no Sealed values and starts with these, sealed under an identity no
    /// listed Service has. When `unanswered`, a Service on a Server that didn't answer may.
    Saved {
        service: LineService,
        unanswered: bool,
        keys: Vec<String>,
    },
}

impl SignedLine {
    /// The line with a Service it calls new, but that starts again under its own ID in `ids`,
    /// named as that one.
    #[must_use]
    pub fn returning(mut self, ids: &BTreeMap<String, ServiceId>) -> Self {
        let (Self::Field { service, .. }
        | Self::Removed { service }
        | Self::Opens { service, .. }
        | Self::Reads { service, .. }
        | Self::Foreign { service, .. }
        | Self::Shares { service, .. }
        | Self::Unlisted { service, .. }
        | Self::Saved { service, .. }) = &mut self;
        if let LineService::New { name } = service
            && let Some(id) = ids.get(name)
        {
            *service = LineService::Running {
                name: name.clone(),
                id: short(*id),
            };
        }
        self
    }
}

fn short(id: ServiceId) -> String {
    id.as_str().get(..12).unwrap_or(id.as_str()).to_owned()
}

impl fmt::Display for SignedLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field {
                service,
                field,
                from,
                to,
                hidden_host,
            } => {
                write!(formatter, "{service} {field}: ")?;
                if let Some(from) = from {
                    write!(formatter, "{from} → ")?;
                }
                formatter.write_str(to)?;
                hidden_host.map_or(Ok(()), |hidden| write!(formatter, " ({hidden})"))
            }
            Self::Removed { service } => write!(formatter, "{service}: removed"),
            Self::Foreign { service, keys } => {
                write!(
                    formatter,
                    "{service} opens secrets sealed for another Environment"
                )?;
                listed(formatter, keys)
            }
            Self::Reads {
                service,
                owner,
                keys,
            } => write!(
                formatter,
                "{service} reads {owner}'s secrets: {}",
                keys.join(", ")
            ),
            Self::Unlisted {
                service,
                shared,
                unanswered,
                keys,
            } => write!(
                formatter,
                "{service} reads {}: {}",
                match (shared, unanswered) {
                    (true, false) => "shared secrets that none of your Servers' Services hold",
                    (false, false) => "secrets that belong to a Service your Servers don't list",
                    (true, true) =>
                        "shared secrets that a Service on a Server that didn't answer may hold",
                    (false, true) =>
                        "secrets that may belong to a Service on a Server that didn't answer",
                },
                keys.join(", ")
            ),
            Self::Saved {
                service,
                unanswered,
                keys,
            } => write!(
                formatter,
                "{service} starts with saved secrets {}: {}",
                match unanswered {
                    true => "that may belong to a Service on a Server that didn't answer",
                    false => "sealed under an identity none of your Servers' Services has",
                },
                keys.join(", ")
            ),
            Self::Opens {
                service,
                owner,
                keys,
            } => {
                write!(formatter, "{service} opens {owner}'s secrets")?;
                listed(formatter, keys)
            }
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

/// `: A, B`, or nothing when a Service holds no secret yet.
fn listed(formatter: &mut fmt::Formatter<'_>, keys: &[String]) -> fmt::Result {
    match keys.is_empty() {
        true => Ok(()),
        false => write!(formatter, ": {}", keys.join(", ")),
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
        rendered(value, &|part| match sealed_here
            .contains(&sealed_digest(&EnvValue::Sealed(part.clone())))
        {
            true => "(secret)".to_owned(),
            false => "(secret, not sealed on this computer)".to_owned(),
        })
    };
    let field =
        |service: &LineService, field: String, from: Option<Said>, to: Said| SignedLine::Field {
            service: service.clone(),
            field,
            from: from.map(|from| from.with_hosts()),
            to: to.with_hosts(),
            hidden_host: to.hidden_host,
        };
    let services = Services::of(patch, base);
    let mut lines = Vec::new();
    for (id, change) in patch.services() {
        let short = short(*id);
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
        for edit in &base.counted_from_newest(*id, edits) {
            for (path, from, to) in edit_shown(edit, &secret) {
                lines.push(field(&service, path, Some(from), to));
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
        lines.extend(services.opened_by(id, &service));
    }
    for draft in patch.new_services() {
        let service = LineService::New {
            name: draft.name.to_string(),
        };
        // Each file as `config_shown` says it, with hosts from its whole text, never noted
        // again from the shortened text.
        let mut files: BTreeMap<String, Said> = (draft.configs().iter().enumerate())
            .map(|(index, config)| {
                let path = format!("configs.{index}.content");
                (path, config_shown(&config.content))
            })
            .collect();
        let plain = unset_fields(draft);
        let mut set = Vec::new();
        differences("", &plain, &with_config_text(draft), &secret, &mut set);
        for (path, _, value) in set {
            let value = files.remove(&path).unwrap_or(value);
            lines.push(field(&service, path, None, value));
        }
        lines.extend(services.opened_by_new(&draft.name, &service));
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

/// What `draft` sets nothing of: the plain draft, without its replica count when `draft` runs
/// in a mode that has none.
fn unset_fields(draft: &RequestedServiceSpec) -> Value {
    let mut plain = json!(plain_draft(&draft.name));
    if let (ServiceMode::Global, Some(mode)) = (&draft.mode, plain.get_mut("mode")) {
        *mode = Value::Null;
    }
    plain
}

fn escape(mut line: SignedLine) -> SignedLine {
    let text = |text: &mut String| *text = escaped(text);
    let service = |service: &mut LineService| match service {
        LineService::New { name } => text(name),
        LineService::Running { name, id } | LineService::Gone { name, id } => {
            text(name);
            text(id);
        }
    };
    match &mut line {
        SignedLine::Field {
            service: on,
            field,
            from,
            to,
            hidden_host: _,
        } => {
            service(on);
            text(field);
            from.iter_mut().for_each(text);
            text(to);
        }
        SignedLine::Removed { service: on } => service(on),
        SignedLine::Opens {
            service: on,
            owner: whose,
            keys,
        }
        | SignedLine::Reads {
            service: on,
            owner: whose,
            keys,
        }
        | SignedLine::Shares {
            service: on,
            holder: whose,
            keys,
        } => {
            service(on);
            text(whose);
            keys.iter_mut().for_each(text);
        }
        SignedLine::Foreign { service: on, keys }
        | SignedLine::Unlisted {
            service: on, keys, ..
        }
        | SignedLine::Saved {
            service: on, keys, ..
        } => {
            service(on);
            keys.iter_mut().for_each(text);
        }
    }
    line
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
                *content = Value::String(config_shown(&spec.content).text);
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

/// A variable as `secret` renders it, with the host of each URL in its raw text.
#[must_use]
pub fn said(value: &EnvValue, secret: Secret<'_>) -> Said {
    let poses = |text: &str| text.contains("(secret");
    let plain = match value {
        EnvValue::Text(text) if poses(text) => " (plain text)",
        EnvValue::Template(template)
            if (template.template.iter())
                .any(|part| matches!(part, EnvPart::Text(text) if poses(text))) =>
        {
            match value.sealed_parts().is_empty() {
                true => " (plain text)",
                false => " (partly plain text)",
            }
        }
        EnvValue::Text(_) | EnvValue::Sealed(_) | EnvValue::Template(_) => "",
    };
    Said::of(value, format!("{}{plain}", secret(value)))
}

/// A variable's change as a person reads it. Two secrets read alike, so a changed one says
/// so, and so does a secret that takes the place of a host a person could read.
fn variable_change(
    from: Option<&EnvValue>,
    to: Option<&EnvValue>,
    secret: Secret<'_>,
) -> (Said, Said) {
    let say =
        |value: Option<&EnvValue>| value.map_or_else(Said::unset, |value| said(value, secret));
    let sealed = |value: Option<&EnvValue>| -> Vec<SealedValue> {
        (value.into_iter().flat_map(EnvValue::sealed_parts).cloned()).collect()
    };
    let (was, now) = (sealed(from), sealed(to));
    let (from, mut to) = (say(from), say(to));
    if !was.is_empty() && !now.is_empty() && was != now {
        to.text.push_str(" (secret changed)");
    }
    if !now.is_empty() && !from.hosts.is_empty() && to.hosts.is_empty() && to.hidden_host.is_none()
    {
        to.hidden_host = Some(HiddenHost::Replaced);
    }
    (from, to)
}

/// `value` when a person reads it as one: any string as itself and a list of strings as one
/// shell line. `None` for a value of parts, an empty one and nothing.
fn whole(value: &Value) -> Option<Said> {
    match value {
        Value::Bool(_) | Value::Number(_) => Some(Said {
            text: value.to_string(),
            ..Said::default()
        }),
        Value::String(text) => Some(Said::text(text)),
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_string) => {
            let words: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            Some(Said {
                text: shell_words::join(&words),
                // Each host from its element as an app gets it, never from the quoted line.
                hosts: words.iter().flat_map(|word| hosts(word)).collect(),
                hidden_host: None,
            })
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

/// ` (15432)` or ` (shop.example.com:443)` for one entry of `ports`, whose place in the list
/// doesn't tell a person which port a change is to. Nothing for one that wasn't there.
fn port_named(port: &Value) -> Option<String> {
    let port: PortPublication = serde_json::from_value(port.clone()).ok()?;
    Some(match port {
        PortPublication::Ingress {
            hostname,
            load_balancer_port,
            ..
        } => format!(" ({hostname}:{load_balancer_port})"),
        PortPublication::Host { published_port, .. } => format!(" ({published_port})"),
    })
}

/// Adds to `into` each part of `from` and `to` that differs, as `(path, from, to)`: a
/// variable of an `environment` map through `secret`, and no value as JSON text. It compares
/// the values and only then says them, so two that differ give a line however alike they read.
fn differences(path: &str, from: &Value, to: &Value, secret: Secret<'_>, into: &mut Vec<Leaf>) {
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
        let mut at = match path.is_empty() {
            true => key.clone(),
            false => format!("{path}.{key}"),
        };
        if path == "ports" && !now.is_null() {
            at.extend(port_named(&was));
        }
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
        let say = |said: Option<Said>| said.unwrap_or_else(Said::unset);
        into.push((path.to_owned(), say(was), say(now)));
    } else if into.len() == before {
        let say = |value: &Value| match value.is_null() {
            true => Said::unset(),
            false => Said {
                text: "(empty)".to_owned(),
                ..Said::default()
            },
        };
        into.push((path.to_owned(), say(from), say(to)));
    }
}

/// Each part of `field` that differs between `from` and `to`, as `(path, from, to)`, one
/// that reads the same on both sides said to have changed.
#[must_use]
pub fn changed(field: &str, from: &Value, to: &Value, secret: Secret<'_>) -> Vec<Leaf> {
    let mut lines = Vec::new();
    differences(field, from, to, secret, &mut lines);
    lines.iter_mut().for_each(say_changed);
    lines
}

/// Says a part changed when both sides of it read the same.
fn say_changed((_, from, to): &mut Leaf) {
    if escaped(&from.to_string()) == escaped(&to.to_string()) {
        to.text.push_str(" (changed)");
    }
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
        Edit::Volume { target, .. } => format!("volume at {target}"),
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
pub fn edit_shown(edit: &Edit, secret: Secret<'_>) -> Vec<Leaf> {
    let setting = setting_of(edit);
    let pair = |from: Value, to: Value| changed(&setting, &from, &to, secret);
    match edit {
        Edit::Var { from, to, .. } => {
            if from == to {
                return Vec::new();
            }
            let (from, to) = variable_change(from.as_ref(), to.as_ref(), secret);
            let mut line = (setting.clone(), from, to);
            say_changed(&mut line);
            vec![line]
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
                content.as_deref().map_or_else(Said::unset, config_shown)
            };
            vec![(setting.clone(), say(from), say(to))]
        }
        Edit::ConfigMounts(change) => pair(json!(change.from), json!(change.to)),
        Edit::Volume { from, to, .. } => {
            let mut line = (setting.clone(), volume_shown(from), volume_shown(to));
            say_changed(&mut line);
            vec![line]
        }
    }
}

/// A Volume as a person reads it before signing: its name and limit, when its data began or
/// was restored, and the start of the digest that names its data.
fn volume_shown(volume: &super::MountedVolume) -> Said {
    let birth = &volume.birth;
    let began = match birth.restored {
        true => "restored",
        false => "began",
    };
    let origin = crate::VolumeOrigin::of(birth).map_or_else(|_| String::new(), |it| it.to_string());
    let labels = match volume.labels.is_empty() {
        true => String::new(),
        false => format!(", labels {}", json!(volume.labels)),
    };
    Said {
        text: format!(
            "{} ({}, {began} {}, data {}{labels})",
            volume.name,
            volume.maximum_bytes,
            birth.made_at.utc(),
            origin.get(..12).unwrap_or(&origin),
        ),
        ..Said::default()
    }
}

/// How many lines of a config file a person reads at each end before the rest is summed.
const CONFIG_ENDS: usize = 3;
/// How many characters of one line of a config file a person reads.
const CONFIG_LINE_CHARS: usize = 200;

/// A config file's content as a person reads it before signing: its size and digest, which
/// name every byte, then its text, whole when short, else its first and last lines, joined by
/// ` ⏎ `, with the host of every URL anywhere in it. Only a line feed ends a line, so a
/// carriage return shows as its escape. Binary content shows only its size and
/// digest.
#[must_use]
pub fn config_shown(content: &[u8]) -> Said {
    use sha2::Digest as _;
    let digest = hex::encode(sha2::Sha256::digest(content));
    let short = digest.get(..12).unwrap_or(&digest);
    let Ok(text) = std::str::from_utf8(content) else {
        return Said {
            text: format!("{} of binary, sha256 {short}", size(content)),
            ..Said::default()
        };
    };
    let lines: Vec<&str> = text.split_terminator('\n').collect();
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
    Said {
        text: format!("{}, sha256 {short}: {body}", size(content)),
        hosts: hosts(&lines.join(" ⏎ ")),
        hidden_host: None,
    }
}

#[cfg(test)]
#[path = "confirm/secrets_tests.rs"]
mod secrets_tests;

#[cfg(test)]
#[path = "confirm_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "confirm_every_field_tests.rs"]
mod every_field_tests;
