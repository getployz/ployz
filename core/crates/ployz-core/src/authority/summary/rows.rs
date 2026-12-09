use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use super::{StorageView, VariableChange, VariablePart, VariableView};
use crate::{
    EnvPart, EnvValue, HostBind, HttpProtocol, IngressLogin, LoginPaths, PortPublication,
    RequestedServiceSpec, TransportProtocol, authority::shown::Shown,
};

/// One change a person reads before signing, drawn from the spec the signature covers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct SummaryRow {
    pub label: String,
    /// What the change is about within the Service, such as a hostname or a Volume.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subject: Option<String>,
    pub risk: RowRisk,
    pub shows: RowShows,
}

/// Ordered as a reader weighs it: data loss first.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum RowRisk {
    Loss,
    Warning,
    None,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RowShows {
    Value {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before: Option<String>,
        after: String,
        /// The first 12 hex digits of the image's `sha256:` digest.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        digest: Option<String>,
    },
    Chips {
        chips: Vec<RowChip>,
    },
    Configs {
        files: Vec<ConfigDiff>,
    },
    Ports {
        ports: Vec<PortChange>,
    },
    /// The label is the whole note.
    Note,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct RowChip {
    pub text: String,
    /// None when there is no version to compare with.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mark: Option<VariableChange>,
    pub sealed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ConfigDiff {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mark: Option<VariableChange>,
    /// Empty when either side isn't UTF-8 text.
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct DiffLine {
    pub sign: DiffSign,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum DiffSign {
    Kept,
    Added,
    Removed,
    /// Unchanged lines left out.
    Gap,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct PortChange {
    pub hostname: String,
    pub public: String,
    pub container: String,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mark: Option<VariableChange>,
}

impl SummaryRow {
    fn new(label: &str, risk: RowRisk, shows: RowShows) -> Self {
        Self {
            label: label.to_owned(),
            subject: None,
            risk,
            shows,
        }
    }

    fn about(mut self, subject: &str) -> Self {
        self.subject = Some(Shown::text(subject).to_string());
        self
    }

    fn risking(mut self, risk: RowRisk) -> Self {
        self.risk = risk;
        self
    }

    pub(super) fn note(text: &str) -> Self {
        Self::new(text, RowRisk::None, RowShows::Note)
    }

    fn chips(label: &str, chips: Vec<RowChip>) -> Option<Self> {
        (!chips.is_empty()).then(|| Self::new(label, RowRisk::None, RowShows::Chips { chips }))
    }

    /// `label` as `after` reads it, or from `before` against a version, which reads as
    /// `fallback` where it leaves the setting out. None when nothing differs.
    pub(super) fn value(
        label: &str,
        compared: Option<Option<String>>,
        after: Option<String>,
        fallback: &str,
    ) -> Option<Self> {
        let before = match compared {
            None => {
                return after.map(|after| Self::new(label, RowRisk::None, plain(None, after)));
            }
            Some(before) if before == after => return None,
            Some(before) => before,
        };
        let or = |value: Option<String>| value.unwrap_or_else(|| fallback.to_owned());
        Some(Self::new(
            label,
            RowRisk::None,
            plain(Some(or(before)), or(after)),
        ))
    }

    pub(super) fn image(label: &str, before: Option<String>, after: String) -> Self {
        Self::new(label, RowRisk::None, plain(before, after))
    }

    /// A mount with a line of its own: the data it holds, a loss when the person must say
    /// yes to it.
    pub(super) fn mount(mount: &StorageView) -> Self {
        let data = match mount.fresh {
            true => "new",
            false => mount.data.as_str(),
        };
        let risk = match mount.confirm {
            true => RowRisk::Loss,
            false => RowRisk::None,
        };
        Self::new(
            "Volume",
            risk,
            plain(None, format!("{}, {data}", Shown::text(&mount.target))),
        )
        .about(&mount.volume)
    }

    pub(super) fn with_digest(mut self, digest: Option<String>) -> Self {
        if let RowShows::Value { digest: shown, .. } = &mut self.shows {
            *shown = digest;
        }
        self
    }
}

fn plain(before: Option<String>, after: String) -> RowShows {
    RowShows::Value {
        before,
        after,
        digest: None,
    }
}

const fn compared(prior: bool, change: VariableChange) -> Option<VariableChange> {
    if prior { Some(change) } else { None }
}

/// Each variable that differs as a chip, warning when one is Sealed.
pub(super) fn variables(
    views: &[VariableView],
    prior: Option<&RequestedServiceSpec>,
) -> Option<SummaryRow> {
    let chips: Vec<RowChip> = (views.iter())
        .filter(|view| prior.is_none() || view.change.is_some())
        .map(|view| {
            let sealed = match view.change {
                Some(VariableChange::Removed) => (prior)
                    .and_then(|prior| prior.container.environment.get(&view.name))
                    .is_some_and(opens_sealed),
                Some(VariableChange::Added | VariableChange::Changed) | None => {
                    (view.value.iter()).any(|part| matches!(part, VariablePart::Sealed { .. }))
                }
            };
            RowChip {
                text: Shown::text(&view.name).to_string(),
                mark: view.change,
                sealed,
            }
        })
        .collect();
    let sealed = prior.is_some() && chips.iter().any(|chip| chip.sealed);
    SummaryRow::chips("Variables", chips).map(|row| match sealed {
        true => row.risking(RowRisk::Warning),
        false => row,
    })
}

fn opens_sealed(value: &EnvValue) -> bool {
    match value {
        EnvValue::Text(_) => false,
        EnvValue::Sealed(_) => true,
        EnvValue::Template(template) => {
            (template.template.iter()).any(|part| matches!(part, EnvPart::Sealed(_)))
        }
    }
}

/// What the Service asks of its host, a warning whenever it asks for any.
pub(super) fn host(prior: Option<Vec<String>>, now: Vec<String>) -> Option<SummaryRow> {
    let was = prior.as_deref();
    let mark = |line: &String| match was {
        None => None,
        Some(was) if was.contains(line) => None,
        Some(_) => Some(VariableChange::Added),
    };
    let mut chips: Vec<RowChip> = (now.iter())
        .map(|line| RowChip {
            text: line.clone(),
            mark: mark(line),
            sealed: false,
        })
        .collect();
    chips.extend(
        (was.unwrap_or_default().iter())
            .filter(|line| !now.contains(line))
            .map(|line| RowChip {
                text: line.clone(),
                mark: Some(VariableChange::Removed),
                sealed: false,
            }),
    );
    let risk = match now.is_empty() {
        true => RowRisk::None,
        false => RowRisk::Warning,
    };
    SummaryRow::chips("Host access", chips).map(|row| row.risking(risk))
}

fn ingress(spec: &RequestedServiceSpec) -> BTreeMap<String, Option<&IngressLogin>> {
    (spec.ports.iter())
        .filter_map(|port| match port {
            PortPublication::Ingress {
                hostname, login, ..
            } => Some((hostname.to_string(), login.as_ref())),
            PortPublication::Host { .. } => None,
        })
        .collect()
}

fn login_words(login: Option<&IngressLogin>) -> String {
    match login.map(|login| &login.paths) {
        None => "off".to_owned(),
        Some(LoginPaths::All | LoginPaths::Open(_)) => "on".to_owned(),
        Some(LoginPaths::Only(paths)) => {
            let paths: Vec<String> = (paths.iter())
                .map(|path| path.as_str().to_owned())
                .collect();
            format!("{} only", paths.join(", "))
        }
    }
}

/// Whether `after` lets a visitor reach more without the login than `before` did.
fn narrows(before: Option<&IngressLogin>, after: Option<&IngressLogin>) -> bool {
    let gated = |login: Option<&IngressLogin>| match login.map(|login| &login.paths) {
        None => 0,
        Some(LoginPaths::Only(_)) => 1,
        Some(LoginPaths::All | LoginPaths::Open(_)) => 2,
    };
    let dropped = |before: &IngressLogin, after: &IngressLogin| {
        (before.only().iter()).any(|path| !after.only().contains(path))
    };
    gated(after) < gated(before)
        || matches!((before, after), (Some(before), Some(after))
            if gated(Some(before)) == 1 && gated(Some(after)) == 1 && dropped(before, after))
}

/// Each domain's Ployz login, its open paths and the header it sends, as they differ.
pub(super) fn logins(
    prior: Option<&RequestedServiceSpec>,
    spec: &RequestedServiceSpec,
) -> Vec<SummaryRow> {
    let was = prior.map(ingress);
    let mut rows = Vec::new();
    for (host, login) in ingress(spec) {
        let known = was.as_ref().and_then(|was| was.get(&host)).copied();
        let before = known.flatten();
        let then = known.map(login_words);
        let now = login_words(login);
        if then.as_ref() != Some(&now) && (login.is_some() || known.is_some()) {
            let risk = match known.is_some() && narrows(before, login) {
                true => RowRisk::Warning,
                false => RowRisk::None,
            };
            rows.push(SummaryRow::new("Ployz login", risk, plain(then, now)).about(&host));
        }
        let Some(login) = login else {
            continue;
        };
        let open = before.map_or(&[][..], IngressLogin::open);
        let mark = |change| compared(known.is_some(), change);
        let mut chips: Vec<RowChip> = (login.open().iter())
            .filter(|path| !open.contains(path))
            .map(|path| RowChip {
                text: path.as_str().to_owned(),
                mark: mark(VariableChange::Added),
                sealed: false,
            })
            .collect();
        let opened = !chips.is_empty();
        chips.extend(
            (open.iter())
                .filter(|path| !login.open().contains(path))
                .map(|path| RowChip {
                    text: path.as_str().to_owned(),
                    mark: Some(VariableChange::Removed),
                    sealed: false,
                }),
        );
        if let Some(row) = SummaryRow::chips("Open paths", chips) {
            rows.push(
                match opened {
                    true => row.risking(RowRisk::Warning),
                    false => row,
                }
                .about(&host),
            );
        }
        let header = before.and_then(|before| before.user_header.as_ref());
        if login.user_header.as_ref() != header {
            let chips = [
                (login.user_header.as_ref(), mark(VariableChange::Added)),
                (header, Some(VariableChange::Removed)),
            ]
            .into_iter()
            .filter_map(|(header, mark)| {
                header.map(|header| RowChip {
                    text: header.as_str().to_owned(),
                    mark,
                    sealed: false,
                })
            })
            .collect();
            rows.extend(
                SummaryRow::chips("Sends who signed in as", chips).map(|row| row.about(&host)),
            );
        }
    }
    rows
}

fn port_change(port: &PortPublication) -> (String, bool, PortChange) {
    match port {
        PortPublication::Ingress {
            hostname,
            load_balancer_port,
            container_port,
            http_protocol,
            ..
        } => (
            hostname.to_string(),
            true,
            PortChange {
                hostname: Shown::text(hostname.as_str()).to_string(),
                public: load_balancer_port.to_string(),
                container: container_port.to_string(),
                protocol: match http_protocol {
                    HttpProtocol::Http => "http",
                    HttpProtocol::Https => "https",
                }
                .to_owned(),
                mark: None,
            },
        ),
        PortPublication::Host {
            bind,
            published_port,
            container_port,
            transport_protocol,
        } => {
            let host = match bind {
                HostBind::All => "host".to_owned(),
                HostBind::Address { address } => address.to_string(),
                HostBind::Prefix { prefix } => prefix.to_string(),
            };
            let protocol = match transport_protocol {
                TransportProtocol::Tcp => "tcp",
                TransportProtocol::Udp => "udp",
            };
            (
                format!("{host}:{published_port}/{protocol}"),
                false,
                PortChange {
                    hostname: host,
                    public: published_port.to_string(),
                    container: container_port.to_string(),
                    protocol: protocol.to_owned(),
                    mark: None,
                },
            )
        }
    }
}

/// The ports that differ, warning when a domain is added or routed elsewhere.
pub(super) fn ports(
    prior: Option<&RequestedServiceSpec>,
    spec: &RequestedServiceSpec,
) -> Option<SummaryRow> {
    let views = |spec: &RequestedServiceSpec| -> BTreeMap<String, (bool, PortChange)> {
        (spec.ports.iter())
            .map(port_change)
            .map(|(key, domain, change)| (key, (domain, change)))
            .collect()
    };
    let was = prior.map(views);
    let mut domain = false;
    let mut ports = Vec::new();
    for (key, (ingress, change)) in views(spec) {
        let mark = match was.as_ref().map(|was| was.get(&key)) {
            None => None,
            Some(None) => Some(VariableChange::Added),
            Some(Some((_, old))) if *old != change => Some(VariableChange::Changed),
            Some(Some(_)) => continue,
        };
        domain |= ingress;
        ports.push(PortChange { mark, ..change });
    }
    for (key, (_, change)) in was.iter().flatten() {
        if !spec.ports.iter().any(|port| port_change(port).0 == *key) {
            ports.push(PortChange {
                mark: Some(VariableChange::Removed),
                ..change.clone()
            });
        }
    }
    let risk = match domain && prior.is_some() {
        true => RowRisk::Warning,
        false => RowRisk::None,
    };
    (!ports.is_empty()).then(|| SummaryRow::new("Ports", risk, RowShows::Ports { ports }))
}

/// Each Config file that differs with its lines, then each mount of one that moved.
pub(super) fn configs(
    prior: Option<&RequestedServiceSpec>,
    spec: &RequestedServiceSpec,
) -> Vec<SummaryRow> {
    let files = |spec: &RequestedServiceSpec| -> BTreeMap<String, Vec<u8>> {
        (spec.config_graph().configs().iter())
            .map(|config| (config.name.clone(), config.content.clone()))
            .collect()
    };
    let now = files(spec);
    let was = prior.map(files);
    let names: BTreeSet<&String> = now
        .keys()
        .chain(was.iter().flat_map(BTreeMap::keys))
        .collect();
    let mut diffs = Vec::new();
    for name in names {
        let after = now.get(name);
        let before = was.as_ref().and_then(|was| was.get(name));
        let mark = match (before, after) {
            (None, None) => continue,
            (Some(before), Some(after)) if before == after => continue,
            (None, Some(_)) => VariableChange::Added,
            (Some(_), None) => VariableChange::Removed,
            (Some(_), Some(_)) => VariableChange::Changed,
        };
        let empty = Vec::new();
        diffs.push(ConfigDiff {
            name: Shown::text(name).to_string(),
            mark: compared(prior.is_some(), mark),
            lines: text_diff(before.unwrap_or(&empty), after.unwrap_or(&empty)),
        });
    }
    let mut rows = Vec::new();
    if !diffs.is_empty() {
        rows.push(SummaryRow::new(
            "Configs",
            RowRisk::None,
            RowShows::Configs { files: diffs },
        ));
    }
    let mounted = |spec: &RequestedServiceSpec| -> BTreeMap<String, String> {
        (spec.config_graph().mounts().iter())
            .map(|mount| {
                let mut words = match &mount.target {
                    Some(target) => Shown::text(target.as_str()).to_string(),
                    None => Shown::text(&format!("/{}", mount.config_name)).to_string(),
                };
                if let Some(mode) = mount.mode {
                    words.push_str(&format!(", mode {mode:04o}"));
                }
                if let Some(uid) = mount.uid {
                    words.push_str(&format!(", uid {uid}"));
                }
                if let Some(gid) = mount.gid {
                    words.push_str(&format!(", gid {gid}"));
                }
                (mount.config_name.clone(), words)
            })
            .collect()
    };
    if let Some(prior) = prior {
        let was = mounted(prior);
        for (name, words) in mounted(spec) {
            if let Some(old) = was.get(&name).filter(|old| **old != words) {
                rows.extend(
                    SummaryRow::value("Mounted at", Some(Some(old.clone())), Some(words), "")
                        .map(|row| row.about(&name)),
                );
            }
        }
    }
    rows
}

const DIFF_CONTEXT: usize = 2;
const DIFF_CELLS: usize = 1_000_000;

/// The lines of `after` against `before`, each change with a little context around it.
fn text_diff(before: &[u8], after: &[u8]) -> Vec<DiffLine> {
    let (Ok(before), Ok(after)) = (std::str::from_utf8(before), std::str::from_utf8(after)) else {
        return Vec::new();
    };
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let signed = match old.len().saturating_mul(new.len()) > DIFF_CELLS {
        true => (old.iter().map(|line| (DiffSign::Removed, *line)))
            .chain(new.iter().map(|line| (DiffSign::Added, *line)))
            .collect(),
        false => common(&old, &new),
    };
    let changed: Vec<bool> = (signed.iter())
        .map(|(sign, _)| *sign != DiffSign::Kept)
        .collect();
    let near = |index: usize| {
        let from = index.saturating_sub(DIFF_CONTEXT);
        let to = index.saturating_add(DIFF_CONTEXT + 1).min(changed.len());
        changed
            .get(from..to)
            .is_some_and(|window| window.contains(&true))
    };
    let mut lines = Vec::new();
    for (index, (sign, text)) in signed.into_iter().enumerate() {
        if near(index) {
            lines.push(DiffLine {
                sign,
                text: text.to_owned(),
            });
        } else if lines
            .last()
            .is_none_or(|line: &DiffLine| line.sign != DiffSign::Gap)
        {
            lines.push(DiffLine {
                sign: DiffSign::Gap,
                text: String::new(),
            });
        }
    }
    if lines.last().is_some_and(|line| line.sign == DiffSign::Gap) {
        lines.pop();
    }
    lines
}

/// `old` turned into `new` through their longest common run of lines.
fn common<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(DiffSign, &'a str)> {
    let width = new.len() + 1;
    let mut longest = vec![0_u32; (old.len() + 1) * width];
    let at = |table: &[u32], row: usize, column: usize| {
        table.get(row * width + column).copied().unwrap_or(0)
    };
    for (row, line) in old.iter().enumerate().rev() {
        for (column, other) in new.iter().enumerate().rev() {
            let length = match line == other {
                true => at(&longest, row + 1, column + 1) + 1,
                false => at(&longest, row + 1, column).max(at(&longest, row, column + 1)),
            };
            if let Some(cell) = longest.get_mut(row * width + column) {
                *cell = length;
            }
        }
    }
    let (mut row, mut column) = (0, 0);
    let mut signed = Vec::with_capacity(old.len() + new.len());
    while let (Some(line), Some(other)) = (old.get(row), new.get(column)) {
        if line == other {
            signed.push((DiffSign::Kept, *line));
            (row, column) = (row + 1, column + 1);
        } else if at(&longest, row + 1, column) >= at(&longest, row, column + 1) {
            signed.push((DiffSign::Removed, *line));
            row += 1;
        } else {
            signed.push((DiffSign::Added, *other));
            column += 1;
        }
    }
    signed.extend(old.iter().skip(row).map(|line| (DiffSign::Removed, *line)));
    signed.extend(new.iter().skip(column).map(|line| (DiffSign::Added, *line)));
    signed
}

/// Every other setting that differs, each under a name a person reads.
pub(super) fn settings(
    prior: Option<&BTreeMap<String, Value>>,
    now: &BTreeMap<String, Value>,
) -> Vec<SummaryRow> {
    let paths: BTreeSet<&String> = now
        .keys()
        .chain(prior.into_iter().flat_map(BTreeMap::keys))
        .collect();
    paths
        .into_iter()
        .filter_map(|path| {
            let (label, subject, unit) = named(path);
            let shown = |value: &Value| words(value, unit);
            let fallback = match path.as_str() {
                "stop_timeout_secs" => {
                    super::duration(u64::from(crate::config::STOP_GRACE_PERIOD_DEFAULT) * 1000)
                }
                _ => "default".to_owned(),
            };
            let row = SummaryRow::value(
                &label,
                prior.map(|prior| prior.get(path).map(shown)),
                now.get(path).map(shown),
                &fallback,
            )?;
            Some(match subject {
                Some(subject) => row.about(subject),
                None => row,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Unit {
    Plain,
    Seconds,
    Millis,
    Bytes,
    Cpus,
    Argv,
}

fn named(path: &str) -> (String, Option<&str>, Unit) {
    for (prefix, label) in [
        ("labels.", "Label"),
        ("sysctls.", "Sysctl"),
        ("resources.ulimits.", "Ulimit"),
    ] {
        if let Some(key) = path.strip_prefix(prefix) {
            return (label.to_owned(), Some(key), Unit::Plain);
        }
    }
    let (label, unit) = match path {
        "stop_timeout_secs" => ("Stop grace period", Unit::Seconds),
        "stop_signal" => ("Stop signal", Unit::Plain),
        "user" => ("User", Unit::Plain),
        "working_directory" => ("Working directory", Unit::Plain),
        "hostname" => ("Hostname", Unit::Plain),
        "init" => ("Init", Unit::Plain),
        "tty" => ("TTY", Unit::Plain),
        "open_stdin" => ("Stdin", Unit::Plain),
        "extra_hosts" => ("Extra hosts", Unit::Plain),
        "cap_drop" => ("Dropped capabilities", Unit::Plain),
        "resources.cpu_nanos" => ("CPU limit", Unit::Cpus),
        "resources.memory_bytes" => ("Memory limit", Unit::Bytes),
        "resources.memory_reservation_bytes" => ("Memory reservation", Unit::Bytes),
        "resources.shared_memory_bytes" => ("Shared memory", Unit::Bytes),
        "pre_deploy.command" => ("Pre-deploy command", Unit::Argv),
        "pre_deploy.timeout_millis" => ("Pre-deploy timeout", Unit::Millis),
        "pre_deploy.user" => ("Pre-deploy user", Unit::Plain),
        "pre_deploy.privileged" => ("Pre-deploy privileged", Unit::Plain),
        path => return (spoken(path), None, Unit::Plain),
    };
    (label.to_owned(), None, unit)
}

/// `resources.device_reservations` as `Resources device reservations`.
fn spoken(path: &str) -> String {
    let words = path.replace(['.', '_'], " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

fn words(value: &Value, unit: Unit) -> String {
    let number = value.as_u64();
    match (unit, number) {
        (Unit::Seconds, Some(seconds)) => return super::duration(seconds.saturating_mul(1000)),
        (Unit::Millis, Some(millis)) => return super::duration(millis),
        (Unit::Bytes, Some(bytes)) => return bytes_words(bytes),
        (Unit::Cpus, Some(nanos)) => return cpus(nanos),
        (Unit::Argv, _) => {
            if let Some(argv) = value.as_array() {
                return (argv.iter())
                    .map(|word| words(word, Unit::Plain))
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
        (Unit::Plain | Unit::Seconds | Unit::Millis | Unit::Bytes | Unit::Cpus, _) => {}
    }
    match value {
        Value::Null => "none".to_owned(),
        Value::Bool(true) => "on".to_owned(),
        Value::Bool(false) => "off".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => Shown::text(text).to_string(),
        Value::Array(items) if items.is_empty() => "none".to_owned(),
        Value::Array(items) => (items.iter())
            .map(|item| words(item, Unit::Plain))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(fields) => (fields.iter())
            .map(|(name, value)| format!("{} {}", Shown::text(name), words(value, Unit::Plain)))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn cpus(nanos: u64) -> String {
    format!("{} CPU", nanos as f64 / 1e9)
}

fn bytes_words(bytes: u64) -> String {
    const UNITS: [(u64, &str); 4] = [
        (1 << 40, "TiB"),
        (1 << 30, "GiB"),
        (1 << 20, "MiB"),
        (1 << 10, "KiB"),
    ];
    UNITS
        .iter()
        .find(|(size, _)| bytes >= *size && bytes.is_multiple_of(*size))
        .map_or_else(
            || format!("{bytes} B"),
            |(size, unit)| format!("{} {unit}", bytes / size),
        )
}
