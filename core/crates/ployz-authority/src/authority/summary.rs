use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;
use uuid::Uuid;

mod rows;

pub use rows::{
    ConfigDiff, DiffLine, DiffSign, PortChange, RowChip, RowRisk, RowShows, SummaryRow,
};

use super::{
    birth::{Before, MountLines, StorageView},
    deploy::run_fields_cleared,
    rule_draft::settings_by_path,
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
    /// Each change from the version approved before, or each setting when there is none,
    /// riskiest first.
    pub rows: Vec<SummaryRow>,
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
        self.base == SummaryBase::Update && self.rows.is_empty()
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
            Some(Before::New) => against(None, SummaryBase::New).noted("New service"),
            Some(Before::Claimed(..) | Before::Unknown(_)) | None => {
                against(None, SummaryBase::Unknown).noted("First signed version")
            }
        }
    }

    fn noted(mut self, note: &str) -> Self {
        self.rows.push(SummaryRow::note(note));
        self
    }

    fn against(
        spec: &RequestedServiceSpec,
        (pinned_tag, source): (Option<&str>, Option<&ReviewedSource>),
        mounted: &MountLines,
        (prior, base): (Option<&RequestedServiceSpec>, SummaryBase),
        names: &BTreeMap<Uuid, ServiceName>,
    ) -> Self {
        let (image, image_row) = image_view(
            &spec.container.image,
            pinned_tag,
            prior.map(|prior| prior.container.image.as_str()),
        );
        let image_row = match source {
            Some(source) if prior.is_none() || image_row.is_some() => Some(SummaryRow::commit(
                &source.repository,
                &source.source.git_ref,
                &source.source.commit,
            )),
            Some(_) | None => image_row,
        };
        let hook_variables = variables(hook_environment(spec), prior.map(hook_environment), names);
        let variables = variables(environment(spec), prior.map(environment), names);
        let storage: Vec<StorageView> = mounted.storage.clone();
        let differs = |pick: fn(&RequestedServiceSpec) -> Value| {
            prior.is_some_and(|prior| pick(prior) != pick(spec))
        };
        let started =
            differs(|spec| serde_json::json!([spec.container.entrypoint, spec.container.command]));
        let checked = differs(|spec| {
            serde_json::to_value(&spec.container.healthcheck).unwrap_or(Value::Null)
        });
        let placed = prior.is_some_and(|prior| placement(prior) != placement(spec));
        let image_default = || Some("Image default".to_owned());
        let (placement_words, command_words, health_words) = match prior {
            None => (placement(spec), command(spec), health(spec)),
            Some(_) => (
                placement(spec).filter(|_| placed),
                started
                    .then(|| command(spec).or_else(image_default))
                    .flatten(),
                checked
                    .then(|| health(spec).or_else(image_default))
                    .flatten(),
            ),
        };
        let host_lines = |spec: &RequestedServiceSpec| -> Vec<String> {
            (super::deploy::host_sensitive(spec).into_iter())
                .map(String::from)
                .collect()
        };
        let host = host_lines(spec);
        let mut rows: Vec<SummaryRow> = image_row.into_iter().collect();
        rows.extend(rows::variables(
            "Variables",
            &variables,
            prior.map(environment),
        ));
        rows.extend(rows::variables(
            "Pre-deploy variables",
            &hook_variables,
            prior.map(hook_environment),
        ));
        rows.extend(storage.iter().map(SummaryRow::mount));
        rows.extend(rows::logins(prior, spec));
        rows.extend(rows::ports(prior, spec));
        rows.extend(rows::configs(prior, spec));
        let then =
            |words: fn(&RequestedServiceSpec) -> Option<String>| rows::Compared::of(prior, words);
        rows.extend(
            [
                (
                    "Placement",
                    placed,
                    then(placement),
                    placement(spec),
                    "Anywhere",
                ),
                (
                    "Start command",
                    started,
                    then(command),
                    command(spec),
                    "Image default",
                ),
                (
                    "Health check",
                    checked,
                    then(health),
                    health(spec),
                    "Image default",
                ),
            ]
            .into_iter()
            .filter(|(_, changed, before, _, _)| {
                matches!(before, rows::Compared::NoVersion) || *changed
            })
            .filter_map(|(label, _, before, after, fallback)| {
                SummaryRow::value(label, before, after, fallback)
            }),
        );
        let host_was = prior.map(|prior| {
            let changed = super::deploy::host_fields(prior) != super::deploy::host_fields(spec);
            (host_lines(prior), changed)
        });
        rows.extend(rows::host(host_was, host.clone()));
        let settings = |spec: &RequestedServiceSpec| settings_by_path(spec, &mounted.targets);
        rows.extend(rows::settings(
            prior.map(settings).as_ref(),
            &settings(spec),
        ));
        rows.sort_by_key(|row| row.risk);
        Self {
            service: spec.name.clone(),
            base,
            rows,
            image,
            source: source.cloned(),
            variables,
            storage,
            placement: placement_words,
            command: command_words,
            health: health_words,
            host,
        }
    }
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

fn image_view(
    image: &str,
    tag: Option<&str>,
    prior: Option<&str>,
) -> (ImageView, Option<SummaryRow>) {
    let (repository, mut named, digest) = split_image(image);
    if named.is_none() {
        named = tag.and_then(|tag| split_image(tag).1);
    }
    let shown = |repository: &str, tag: Option<&String>| match tag {
        Some(tag) => Shown::text(&format!("{repository}:{tag}")).to_string(),
        None => Shown::text(repository).to_string(),
    };
    let short = |digest: Option<&String>| -> Option<String> {
        digest.map(|hex| hex.chars().take(12).collect())
    };
    let full = digest.as_ref().map(|hex| format!("sha256:{hex}"));
    let now = shown(&repository, named.as_ref());
    let row = |before| SummaryRow::image("Image", before, now.clone()).with_full(full.clone());
    let (was, row) = match prior.map(split_image) {
        None => (None, Some(row(None).with_digest(short(digest.as_ref())))),
        Some((was_repository, was_tag, _)) if was_repository != repository || was_tag != named => {
            let before = shown(&was_repository, was_tag.as_ref());
            let was = match was_repository == repository {
                true => was_tag.unwrap_or_else(|| "untagged".to_owned()),
                false => before.clone(),
            };
            let row = row(Some(before)).with_digest(short(digest.as_ref()));
            (Some(was), Some(row))
        }
        Some((_, _, was_digest)) if was_digest != digest => {
            let was = short(was_digest.as_ref());
            let before = was.clone().unwrap_or_else(|| "untagged".to_owned());
            let after = short(digest.as_ref()).unwrap_or_else(|| now.clone());
            let mut row = SummaryRow::image("Image", Some(before), after).with_full(full.clone());
            row.subject = Some(now.clone());
            (was, Some(row))
        }
        Some(_) => (None, None),
    };
    let view = ImageView {
        repository,
        tag: named,
        digest,
        was,
    };
    (view, row)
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

fn environment(spec: &RequestedServiceSpec) -> &BTreeMap<String, EnvValue> {
    &spec.container.environment
}

fn hook_environment(spec: &RequestedServiceSpec) -> &BTreeMap<String, EnvValue> {
    static NO_HOOK: BTreeMap<String, EnvValue> = BTreeMap::new();
    spec.pre_deploy
        .as_ref()
        .map_or(&NO_HOOK, |hook| &hook.environment)
}

fn variables(
    now: &BTreeMap<String, EnvValue>,
    was: Option<&BTreeMap<String, EnvValue>>,
    names: &BTreeMap<Uuid, ServiceName>,
) -> Vec<VariableView> {
    let Some(was) = was else {
        return (now.iter())
            .map(|(name, value)| VariableView {
                name: name.clone(),
                value: value_parts(value, names),
                change: None,
            })
            .collect();
    };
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

#[cfg(test)]
#[path = "summary_tests.rs"]
mod tests;
