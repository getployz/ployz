use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;
use uuid::Uuid;

use super::{
    birth::{Before, MountLines, StorageView},
    deploy::run_fields_cleared,
    rule_draft::others,
    shown::Shown,
    source::ReviewedSource,
};
use crate::{
    EnvPart, EnvValue, HealthcheckSpec, PlacementConstraint, Region, RequestedServiceSpec,
    SealedScope, ServiceName,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ChangeSummary {
    pub service: ServiceName,
    pub base: SummaryBase,
    /// What changes, a few words each: `New service`, or each difference from the version
    /// approved before. Empty when there is none to compare with.
    pub changes: Vec<String>,
    pub image: ImageView,
    /// The source a Server builds, when `image` is its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<ReviewedSource>,
    /// Each variable, or against an approved version only those that differ.
    pub variables: Vec<VariableView>,
    /// Each mount with a line of its own; against an approved version, those that keep its
    /// data are left out.
    pub storage: Vec<StorageView>,
    /// Where it runs, in words, when that is signed. Against an approved version, only when
    /// it changed, as with `command` and `health`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement: Option<String>,
    /// The entrypoint, then the command, as one line.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub health: Option<String>,
    /// What it asks of the host beyond an ordinary Container.
    pub host: Vec<String>,
    /// Every other setting it signs, as the exact text writes it, but for the labels
    /// Ployz Cloud sets for itself and a default stop timeout.
    pub other: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum SummaryBase {
    /// No Deployment ran it.
    New,
    /// The version a person approved before.
    Update,
    /// Nothing it can check.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ImageView {
    /// The repository, without tag or digest.
    pub repository: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tag: Option<String>,
    /// The 64 hex digits of its `sha256:` digest.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest: Option<String>,
    /// The approved version's tag, or the first 12 digits of its digest when only that
    /// changed, when the image changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub was: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct VariableView {
    pub name: String,
    /// Empty when it was removed.
    pub value: Vec<VariablePart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub change: Option<VariableChange>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum VariablePart {
    Text {
        text: String,
    },
    Sealed {
        key: String,
        /// The Service it was authored on, by name, when that Service is signed here.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        service: Option<String>,
        /// That Service's ID, for a client that knows its name, when it isn't signed here.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        service_id: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum VariableChange {
    Added,
    Changed,
    Removed,
}

impl ChangeSummary {
    #[must_use]
    pub fn is_unchanged(&self) -> bool {
        self.base == SummaryBase::Update && self.changes == [NO_CHANGES] && self.host.is_empty()
    }

    #[must_use]
    pub fn of(
        spec: &RequestedServiceSpec,
        sourced: (Option<&str>, Option<&ReviewedSource>),
        mounted: &MountLines,
        before: Option<&Before>,
        names: &BTreeMap<Uuid, ServiceName>,
    ) -> Self {
        let against = |prior, base| Self::against(spec, sourced, mounted, (prior, base), names);
        match before {
            Some(Before::Approved(approved)) => against(Some(approved.spec()), SummaryBase::Update),
            Some(Before::New) => against(None, SummaryBase::New),
            Some(Before::Claimed(_, claimed)) => {
                let mut changes = against(Some(claimed), SummaryBase::Update).changes;
                changes.push("against an unchecked version".to_owned());
                Self {
                    changes,
                    ..against(None, SummaryBase::Unknown)
                }
            }
            Some(Before::Unknown(_)) | None => against(None, SummaryBase::Unknown),
        }
    }

    fn against(
        spec: &RequestedServiceSpec,
        (pinned_tag, source): (Option<&str>, Option<&ReviewedSource>),
        mounted: &MountLines,
        (prior, base): (Option<&RequestedServiceSpec>, SummaryBase),
        names: &BTreeMap<Uuid, ServiceName>,
    ) -> Self {
        let (image, mut imaged) = image_view(
            &spec.container.image,
            pinned_tag,
            prior.map(|prior| prior.container.image.as_str()),
        );
        if let Some(source) = source.filter(|_| imaged.is_some()) {
            imaged = Some(format!("Commit {}", source.source.commit.short()));
        }
        let variables = variables(spec, prior, names);
        let storage: Vec<StorageView> = mounted.storage.clone();
        let lines = |spec: &RequestedServiceSpec, scoped: bool| -> Vec<String> {
            (others(spec, &mounted.targets, scoped).into_iter())
                .map(String::from)
                .collect()
        };
        let differs = |pick: fn(&RequestedServiceSpec) -> Value| {
            prior.is_some_and(|prior| pick(prior) != pick(spec))
        };
        let started =
            differs(|spec| serde_json::json!([spec.container.entrypoint, spec.container.command]));
        let checked = differs(|spec| {
            serde_json::to_value(&spec.container.healthcheck).unwrap_or(Value::Null)
        });
        let placed = prior.is_some_and(|prior| placement(prior) != placement(spec));
        let logins = login_changes(prior, spec);
        let image_default = || Some("Image default".to_owned());
        let (placement, command, health, other) = match prior {
            None => (
                placement(spec),
                command(spec),
                health(spec),
                lines(spec, false),
            ),
            Some(prior) => {
                let was = lines(prior, true);
                let now = lines(spec, false);
                let field = |line: &str| {
                    let mut words = line.split(' ');
                    match (words.next().unwrap_or_default(), words.next()) {
                        ("pre-deploy", Some(name))
                            if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
                        {
                            format!("pre-deploy {name}")
                        }
                        ("pre-deploy", _) => "pre-deploy command".to_owned(),
                        (first, _) => first.to_owned(),
                    }
                };
                let fields: BTreeSet<String> = now.iter().map(|line| field(line)).collect();
                let mut other: Vec<String> = (lines(spec, true).iter().zip(&now))
                    .filter(|(scoped, _)| !was.contains(scoped))
                    .map(|(_, shown)| shown.clone())
                    .collect();
                other.extend(
                    (was.iter())
                        .map(|line| field(line))
                        .filter(|name| !fields.contains(name))
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .map(|name| format!("{name} back to default")),
                );
                (
                    placement(spec).filter(|_| placed),
                    started
                        .then(|| command(spec).or_else(image_default))
                        .flatten(),
                    checked
                        .then(|| health(spec).or_else(image_default))
                        .flatten(),
                    other,
                )
            }
        };
        let host = super::deploy::host_sensitive(spec)
            .into_iter()
            .map(String::from)
            .collect();
        let changes = match base {
            SummaryBase::New => [vec!["New service".to_owned()], logins].concat(),
            SummaryBase::Unknown => {
                [vec!["No approved version to compare".to_owned()], logins].concat()
            }
            SummaryBase::Update => changes(
                imaged,
                &variables,
                &storage,
                (placed, checked, started),
                (&logins, other.len()),
            ),
        };
        Self {
            service: spec.name.clone(),
            base,
            changes,
            image,
            source: source.cloned(),
            variables,
            storage,
            placement,
            command,
            health,
            host,
            other,
        }
    }
}

fn login_changes(prior: Option<&RequestedServiceSpec>, spec: &RequestedServiceSpec) -> Vec<String> {
    let logins = |spec: &RequestedServiceSpec| -> BTreeMap<String, Option<crate::IngressLogin>> {
        spec.ports
            .iter()
            .filter_map(|port| match port {
                crate::PortPublication::Ingress {
                    hostname, login, ..
                } => Some((hostname.to_string(), login.clone())),
                crate::PortPublication::Host { .. } => None,
            })
            .collect()
    };
    let was = prior.map(logins).unwrap_or_default();
    logins(spec)
        .into_iter()
        .filter_map(|(hostname, login)| {
            let before = was.get(&hostname).cloned().flatten();
            match (before, login) {
                (before, Some(login)) if before.as_ref() != Some(&login) => {
                    Some(format!("{hostname} {}", login.shown()))
                }
                (Some(_), None) => Some(format!("{hostname} no longer requires Ployz login")),
                _ => None,
            }
        })
        .collect()
}

fn split_image(image: &str) -> (String, Option<String>, Option<String>) {
    let reference = crate::ImageRef::new(image);
    let digest = (reference.digest)
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(str::to_owned);
    let name = reference.name;
    let slash = name.rfind('/').map_or(0, |at| at + 1);
    match name[slash..].rfind(':') {
        Some(colon) => (
            name[..slash + colon].to_owned(),
            Some(name[slash + colon + 1..].to_owned()),
            digest,
        ),
        None => (name.to_owned(), None, digest),
    }
}

fn image_view(image: &str, tag: Option<&str>, prior: Option<&str>) -> (ImageView, Option<String>) {
    let (repository, mut named, digest) = split_image(image);
    if named.is_none() {
        named = tag.and_then(|tag| split_image(tag).1);
    }
    let shown = |repository: &str, tag: Option<&String>| match tag {
        Some(tag) => format!("{repository}:{tag}"),
        None => repository.to_owned(),
    };
    let (was, change) = match prior.map(split_image) {
        Some((was_repository, was_tag, _)) if was_repository != repository => {
            let was = shown(&was_repository, was_tag.as_ref());
            let change = format!("Image {was} → {}", shown(&repository, named.as_ref()));
            (Some(was), Some(change))
        }
        Some((_, was_tag, _)) if was_tag != named => {
            let was = was_tag.unwrap_or_else(|| "untagged".to_owned());
            let now = named.clone().unwrap_or_else(|| "untagged".to_owned());
            let change = format!("Image {was} → {now}");
            (Some(was), Some(change))
        }
        Some((_, _, was_digest)) if was_digest != digest => {
            let was = was_digest.map(|hex| hex.chars().take(12).collect());
            (was, Some("New image build".to_owned()))
        }
        _ => (None, None),
    };
    let view = ImageView {
        repository,
        tag: named,
        digest,
        was,
    };
    (view, change)
}

fn value_parts(value: &EnvValue, names: &BTreeMap<Uuid, ServiceName>) -> Vec<VariablePart> {
    let sealed = |sealed: &crate::SealedValue| {
        let (service, service_id) = match sealed.scope {
            SealedScope::Shared => (None, None),
            SealedScope::Service(id) => match names.get(&id) {
                Some(name) => (Some(name.to_string()), None),
                None => (None, Some(id.to_string())),
            },
        };
        VariablePart::Sealed {
            key: sealed.key.clone(),
            service,
            service_id,
        }
    };
    match value {
        EnvValue::Text(text) => vec![VariablePart::Text { text: text.clone() }],
        EnvValue::Sealed(value) => vec![sealed(value)],
        EnvValue::Template(template) => (template.template.iter())
            .map(|part| match part {
                EnvPart::Text(text) => VariablePart::Text { text: text.clone() },
                EnvPart::Sealed(value) => sealed(value),
            })
            .collect(),
    }
}

fn variables(
    spec: &RequestedServiceSpec,
    prior: Option<&RequestedServiceSpec>,
    names: &BTreeMap<Uuid, ServiceName>,
) -> Vec<VariableView> {
    let now = &spec.container.environment;
    let Some(prior) = prior else {
        return (now.iter())
            .map(|(name, value)| VariableView {
                name: name.clone(),
                value: value_parts(value, names),
                change: None,
            })
            .collect();
    };
    let was = &prior.container.environment;
    let json = |value: &EnvValue| serde_json::to_value(value).unwrap_or(Value::Null);
    let mut views: Vec<VariableView> = (now.iter())
        .filter_map(|(name, value)| {
            let change = match was.get(name) {
                None => VariableChange::Added,
                Some(old) if json(old) != json(value) => VariableChange::Changed,
                Some(_) => return None,
            };
            Some(VariableView {
                name: name.clone(),
                value: value_parts(value, names),
                change: Some(change),
            })
        })
        .collect();
    views.extend(
        (was.keys())
            .filter(|name| !now.contains_key(*name))
            .map(|name| VariableView {
                name: name.clone(),
                value: Vec::new(),
                change: Some(VariableChange::Removed),
            }),
    );
    views.sort_by(|left, right| left.name.cmp(&right.name));
    views
}

fn placement(spec: &RequestedServiceSpec) -> Option<String> {
    let signed = run_fields_cleared(spec);
    let mut regions: BTreeSet<String> = signed
        .regions
        .keys()
        .map(|region| region.as_str().to_owned())
        .collect();
    let mut rules = Vec::new();
    for constraint in &signed.placement.constraints {
        match Region::required_by(constraint) {
            Some(region) => {
                regions.insert(region.as_str().to_owned());
            }
            None => rules.push(constraint_words(constraint)),
        }
    }
    let mut words: Vec<String> = Vec::new();
    if !regions.is_empty() {
        let named: Vec<&str> = regions.iter().map(String::as_str).collect();
        words.push(match named.as_slice() {
            ["default"] => "Default region".to_owned(),
            [one] => format!("{one} region"),
            many => format!("{} regions", many.join(", ")),
        });
    }
    words.extend(rules);
    (!words.is_empty()).then(|| words.join(", "))
}

fn constraint_words(constraint: &PlacementConstraint) -> String {
    let text = constraint.as_str();
    let (key, value, equal) = match text.split_once("==") {
        Some((key, value)) => (key, value, true),
        None => {
            let (key, value) = text.split_once("!=").unwrap_or((text, ""));
            (key, value, false)
        }
    };
    match (key.strip_prefix("node.labels."), equal) {
        (None, true) => format!("Server {value}"),
        (None, false) => format!("Not on server {value}"),
        (Some(label), true) => format!("Servers labelled {label}={value}"),
        (Some(label), false) => format!("Servers not labelled {label}={value}"),
    }
}

fn command(spec: &RequestedServiceSpec) -> Option<String> {
    let words = |argv: &[String]| {
        argv.iter()
            .map(|word| Shown::text(word).to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let container = &spec.container;
    match (
        container.entrypoint.is_empty(),
        container.command.is_empty(),
    ) {
        (true, true) => None,
        (true, false) => Some(words(&container.command)),
        (false, true) => Some(format!("entrypoint {}", words(&container.entrypoint))),
        (false, false) => Some(format!(
            "entrypoint {}, command {}",
            words(&container.entrypoint),
            words(&container.command)
        )),
    }
}

fn health(spec: &RequestedServiceSpec) -> Option<String> {
    let words = match spec.container.healthcheck.as_ref()? {
        HealthcheckSpec::Disabled => "Off".to_owned(),
        HealthcheckSpec::Http(check) => format!(
            "HTTP {} on port {}, up to {} to start",
            check.path,
            check.port,
            duration(u64::from(check.timeout_seconds) * 1000)
        ),
        HealthcheckSpec::Configured(check) => {
            let test = check.test.as_slice();
            let mut words = match (test.first().map(String::as_str), test.get(1..)) {
                (Some("CMD-SHELL"), Some(shell)) => {
                    format!("sh -c {}", Shown::text(&shell.join(" ")))
                }
                (Some("CMD"), Some(argv)) => argv
                    .iter()
                    .map(|word| Shown::text(word).to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => test.join(" "),
            };
            if let Some(interval) = check.interval_millis {
                words.push_str(&format!(" every {}", duration(interval)));
            }
            if let Some(timeout) = check.timeout_millis {
                words.push_str(&format!(", {} timeout", duration(timeout)));
            }
            match check.retries {
                Some(1) => words.push_str(", 1 retry"),
                Some(retries) => words.push_str(&format!(", {retries} retries")),
                None => {}
            }
            if let Some(start) = check.deadline_millis.or(check.start_period_millis) {
                words.push_str(&format!(", up to {} to start", duration(start)));
            }
            if let Some(interval) = check.start_interval_millis {
                words.push_str(&format!(", every {} while starting", duration(interval)));
            }
            words
        }
    };
    Some(words)
}

fn duration(millis: u64) -> String {
    match millis {
        0 => "0 s".to_owned(),
        millis if millis % 3_600_000 == 0 => format!("{} h", millis / 3_600_000),
        millis if millis % 60_000 == 0 => format!("{} min", millis / 60_000),
        millis if millis % 1000 == 0 => format!("{} s", millis / 1000),
        millis => format!("{millis} ms"),
    }
}

const NO_CHANGES: &str = "No setting changes";

fn changes(
    image: Option<String>,
    variables: &[VariableView],
    storage: &[StorageView],
    (placed, checked, started): (bool, bool, bool),
    (logins, other): (&[String], usize),
) -> Vec<String> {
    let mut changes: Vec<String> = image.into_iter().collect();
    let count = |change: VariableChange| {
        variables
            .iter()
            .filter(|view| view.change == Some(change))
            .count()
    };
    for (change, verb) in [
        (VariableChange::Added, "added"),
        (VariableChange::Changed, "changed"),
        (VariableChange::Removed, "removed"),
    ] {
        match count(change) {
            0 => {}
            1 => changes.push(format!("1 variable {verb}")),
            many => changes.push(format!("{many} variables {verb}")),
        }
    }
    for mount in storage {
        changes.push(match (mount.fresh, mount.confirm) {
            (true, _) => format!("Volume {} new", mount.volume),
            (false, true) => format!("Volume {} uses existing data", mount.volume),
            (false, false) => format!("Volume {} mount changed", mount.volume),
        });
    }
    if placed {
        changes.push("Placement changed".to_owned());
    }
    if started {
        changes.push("Start command changed".to_owned());
    }
    if checked {
        changes.push("Health check changed".to_owned());
    }
    changes.extend(logins.iter().cloned());
    match other {
        0 => {}
        1 => changes.push("1 other setting changed".to_owned()),
        many => changes.push(format!("{many} other settings changed")),
    }
    if changes.is_empty() {
        changes.push(NO_CHANGES.to_owned());
    }
    changes
}

#[cfg(test)]
#[path = "summary_tests.rs"]
mod tests;
