//! The Settings of a Service a command stages, by path: `web.image`, `web.cpuLimit`,
//! `web.env.KEY` and the rest. Each writes its value into a copy of the spec, and the
//! Patch edits are what changed, so two Settings of one edit, such as `cpuLimit` and
//! `memLimit`, stage together.

use std::num::NonZeroU32;

use ployz_core::authority::deploy::pins_tag;
use ployz_core::config::{
    self, ServiceHealthcheck, ServiceSettingInput, command_healthcheck, http_healthcheck_port,
    lower_hook, lower_placement,
};
use ployz_core::patch::{Edit, Patch, ServiceChange, edits_between, land_edits};
use ployz_core::{
    ByteQuantity, CpuNanos, EnvValue, HealthcheckSpec, Hint, HttpHealthcheck, Region,
    RequestedServiceSpec, RestartPolicy, ServiceId, ServiceMode, ServiceName, UpdateOrder,
};
use serde_json::{Value, json};

use super::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Setting {
    Image,
    Command,
    Entrypoint,
    Replicas,
    Healthcheck,
    CpuLimit,
    MemLimit,
    RestartPolicy,
    MaxRetries,
    PreDeployCommand,
    PreDeployTimeout,
    StopGracePeriod,
    StopSignal,
    UpdateOrder,
    SnapshotBeforeStart,
    Var(String),
}

/// Every Setting but variables, in the order `get` lists them, with its name.
const NAMED: [(&str, Setting); 15] = [
    ("image", Setting::Image),
    ("command", Setting::Command),
    ("entrypoint", Setting::Entrypoint),
    ("replicas", Setting::Replicas),
    ("healthcheck", Setting::Healthcheck),
    ("cpuLimit", Setting::CpuLimit),
    ("memLimit", Setting::MemLimit),
    ("restartPolicy", Setting::RestartPolicy),
    ("maxRetries", Setting::MaxRetries),
    ("preDeployCommand", Setting::PreDeployCommand),
    ("preDeployTimeout", Setting::PreDeployTimeout),
    ("stopGracePeriod", Setting::StopGracePeriod),
    ("stopSignal", Setting::StopSignal),
    ("updateOrder", Setting::UpdateOrder),
    ("snapshotBeforeStart", Setting::SnapshotBeforeStart),
];

/// `SERVICE` or `SERVICE.SETTING`. The Service is a name or a Service ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Address {
    pub(crate) service: String,
    pub(crate) setting: Option<Setting>,
}

/// The value a Setting moves to.
#[derive(Clone, Debug)]
pub(crate) enum To {
    Text(String),
    Sealed(EnvValue),
    Unset,
}

impl Address {
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        let (service, setting) = match text.split_once('.') {
            None => (text, None),
            Some((service, setting)) => (service, Some(setting)),
        };
        if service.is_empty() {
            return Err(Error::usage("Name a Service first, as in web.image."));
        }
        let setting = setting
            .map(|setting| {
                if let Some((_, named)) = NAMED.iter().find(|(name, _)| *name == setting) {
                    return Ok(named.clone());
                }
                match setting.strip_prefix("env.") {
                    Some(key) if !key.is_empty() => Ok(Setting::Var(key.to_owned())),
                    _ => Err(Error::usage(format!(
                        "{service} has no Setting {setting} that Ployz stages."
                    ))
                    .hint(Hint::Valid(
                        (NAMED.iter().map(|(name, _)| *name))
                            .chain(["env.KEY"])
                            .map(|name| format!("{service}.{name}"))
                            .collect(),
                    ))),
                }
            })
            .transpose()?;
        Ok(Self {
            service: service.to_owned(),
            setting,
        })
    }
}

impl std::fmt::Display for Setting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Var(key) = self {
            return write!(formatter, "env.{key}");
        }
        formatter.write_str(
            (NAMED.iter())
                .find(|(_, setting)| setting == self)
                .map_or("", |(name, _)| name),
        )
    }
}

/// `spec` with what `patch` stages on Service `id` landed, so a second Setting of one
/// edit, such as `memLimit` after `cpuLimit`, keeps the first.
pub(crate) fn with_staged(
    spec: &RequestedServiceSpec,
    patch: &Patch,
    id: ServiceId,
) -> RequestedServiceSpec {
    let mut was = spec.clone();
    if let Some(ServiceChange::Edit { edits, .. }) = patch.services().get(&id) {
        land_edits(edits, &mut was);
    }
    was
}

/// A minimal spec of a new Service that runs `image`, which Settings then fill in.
pub(crate) fn draft(name: &ServiceName, image: &str) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": image, "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
    }))
    .expect("a minimal Service spec")
}

impl Setting {
    /// Write `to` into this Setting of `spec`.
    pub(crate) fn write(&self, spec: &mut RequestedServiceSpec, to: To) -> Result<(), Error> {
        let service = spec.name.clone();
        let to = match (self, to) {
            (Self::Var(key), to) => {
                let reading = (key == "PORT").then(|| check_reading_port(spec)).flatten();
                match to {
                    To::Text(text) => spec
                        .container
                        .environment
                        .insert(key.clone(), EnvValue::Text(text)),
                    To::Sealed(value) => spec.container.environment.insert(key.clone(), value),
                    To::Unset => spec.container.environment.remove(key),
                };
                if let Some((path, timeout)) = reading {
                    put_http_check(spec, path, None, timeout)?;
                }
                return Ok(());
            }
            (_, To::Sealed(_)) => {
                return Err(Error::usage(format!(
                    "Only a variable can be secret; {service}.{self} can't."
                )));
            }
            (Self::Image | Self::Replicas, To::Unset) => {
                return Err(Error::usage(format!(
                    "{service}.{self} can't be unset, only set to another value."
                )));
            }
            (_, To::Text(text)) => Some(text),
            (_, To::Unset) => None,
        };
        match (self, to) {
            (Self::Image, Some(image)) => {
                if image.trim().is_empty() {
                    return Err(Error::usage(
                        "An image needs a name, like nginx:1.29-alpine.",
                    ));
                }
                // The tag a Server runs pinned is no change.
                if !pins_tag(&image, &spec.container.image) {
                    spec.container.image = image;
                }
            }
            (Self::Command, to) => spec.container.command = words(to)?,
            (Self::Entrypoint, to) => spec.container.entrypoint = words(to)?,
            (Self::Replicas, Some(count)) => replicas(spec, &count)?,
            (Self::Image | Self::Replicas | Self::Var(_), _) => unreachable!("handled above"),
            (setting, None) => setting.unset(spec)?,
            (setting, Some(text)) => {
                let input = setting.authored(&text).map_err(|error| {
                    Error::usage(format!("{service}.{setting}: {}", error.message))
                })?;
                setting.set(spec, input)?;
            }
        }
        Ok(())
    }

    /// The edits that write `to` into this Setting of `was`, a spec with what is already
    /// staged landed on it.
    pub(crate) fn edits(&self, was: &RequestedServiceSpec, to: To) -> Result<Vec<Edit>, Error> {
        let mut now = was.clone();
        self.write(&mut now, to)?;
        Ok(edits_between(was, &now).expect("a Setting writes only what an edit carries"))
    }

    /// `text` as the authored setting this one is, checked by the rules the dashboard uses.
    ///
    /// Text that reads as a JSON array or object, or a number, is that JSON, so
    /// `["npm","run","migrate"]` is a pre-deploy command run without a shell. Text that
    /// starts so but isn't JSON, such as `[ -f done ] || migrate`, stays a line.
    fn authored(&self, text: &str) -> Result<ServiceSettingInput, config::ConfigError> {
        let mut value = match text.trim_start().starts_with(['[', '{']) || is_number(text) {
            true => serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
            false => json!(text),
        };
        let field = match (self, &mut value) {
            (Self::Healthcheck, Value::String(_)) => "healthcheckPath",
            (Self::Healthcheck, Value::Object(check)) => {
                // ployz.ts writes a check without its type, which its fields tell.
                if !check.contains_key("type") {
                    let kind = match check.contains_key("command") {
                        true => "command",
                        false => "http",
                    };
                    check.insert("type".into(), json!(kind));
                }
                check
                    .entry("timeoutSeconds")
                    .or_insert(json!(config::HEALTHCHECK_TIMEOUT_DEFAULT));
                "healthcheck"
            }
            (Self::MemLimit, Value::String(size)) => {
                value = gigabytes(size).map_or(value.clone(), |gb| json!(gb));
                "memLimit"
            }
            (Self::StopSignal, Value::String(signal)) => {
                let signal = signal.to_ascii_uppercase();
                value = match signal.starts_with("SIG") {
                    true => json!(signal),
                    false => json!(format!("SIG{signal}")),
                };
                "stopSignal"
            }
            (Self::SnapshotBeforeStart, Value::String(names)) => {
                value = json!(names.split(',').map(str::trim).collect::<Vec<_>>());
                "snapshotBeforeStart"
            }
            (setting, _) => NAMED
                .iter()
                .find(|(_, named)| named == setting)
                .map_or("", |(name, _)| name),
        };
        ServiceSettingInput::parse(json!({ "field": field, "value": value }))
    }

    /// Write a checked authored value into `spec`, lowered as a Deploy of it was.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "`authored` reads each Setting as its own field, never another's"
    )]
    fn set(
        &self,
        spec: &mut RequestedServiceSpec,
        input: ServiceSettingInput,
    ) -> Result<(), Error> {
        let service = spec.name.clone();
        let container = &mut spec.container;
        match input {
            ServiceSettingInput::Healthcheck(check) => match check {
                ServiceHealthcheck::None => {
                    spec.container.healthcheck = Some(HealthcheckSpec::Disabled);
                }
                ServiceHealthcheck::Http {
                    path,
                    port,
                    timeout_seconds,
                } => put_http_check(spec, path, port, timeout_seconds)?,
                ServiceHealthcheck::Command {
                    command,
                    timeout_seconds,
                } => {
                    spec.container.healthcheck =
                        Some(command_healthcheck(&command, timeout_seconds));
                }
            },
            ServiceSettingInput::HealthcheckPath(path) => {
                let timeout = match &spec.container.healthcheck {
                    Some(HealthcheckSpec::Http(check)) => check.timeout_seconds,
                    _ => config::HEALTHCHECK_TIMEOUT_DEFAULT,
                };
                put_http_check(spec, path, None, timeout)?;
            }
            ServiceSettingInput::CpuLimit(cpus) => {
                container.resources.cpu_nanos = cpus
                    .map(CpuNanos::from_cpus)
                    .transpose()?
                    .filter(|nanos| nanos.get() > 0);
            }
            ServiceSettingInput::MemLimit(gb) => {
                // Whole bytes, as a Deploy of the setting rounds them.
                container.resources.memory_bytes = gb
                    .map(|gb| ByteQuantity::try_from((gb * 1_000_000_000.0).round() as i64))
                    .transpose()?;
            }
            ServiceSettingInput::RestartPolicy(policy) => {
                container.restart = match (policy.0, &container.restart) {
                    (
                        RestartPolicy::OnFailure { .. },
                        RestartPolicy::OnFailure {
                            maximum_retry_count,
                        },
                    ) => RestartPolicy::OnFailure {
                        maximum_retry_count: *maximum_retry_count,
                    },
                    (RestartPolicy::OnFailure { .. }, _) => RestartPolicy::OnFailure {
                        maximum_retry_count: Some(i64::from(config::default_max_retries())),
                    },
                    (policy, _) => policy,
                };
            }
            ServiceSettingInput::MaxRetries(retries) => {
                let RestartPolicy::OnFailure {
                    maximum_retry_count,
                } = &mut container.restart
                else {
                    return Err(Error::usage(format!(
                        "{service}.maxRetries counts restarts only with the on-failure restart policy."
                    ))
                    .hint(Hint::Next(format!(
                        "ployz set {service}.restartPolicy=on-failure"
                    ))));
                };
                *maximum_retry_count = Some(i64::from(retries));
            }
            ServiceSettingInput::PreDeployCommand(Some(command)) => {
                let timeout = (spec.pre_deploy.as_ref())
                    .and_then(|hook| hook.timeout_millis)
                    .map(|millis| u16::try_from(millis / 1000).unwrap_or(u16::MAX));
                let made = lower_hook(Some(&command), Vec::new(), timeout)
                    .map_err(|error| {
                        Error::usage(format!("{service}.preDeployCommand: {}", error.message))
                    })?
                    .expect("a command makes a hook");
                match &mut spec.pre_deploy {
                    Some(hook) => hook.command = made.command,
                    None => spec.pre_deploy = Some(made),
                }
            }
            ServiceSettingInput::PreDeployTimeout(Some(seconds)) => {
                let Some(hook) = &mut spec.pre_deploy else {
                    return Err(Error::usage(format!(
                        "{service} has no pre-deploy command for a timeout to limit."
                    ))
                    .hint(Hint::Next(format!(
                        "ployz set {service}.preDeployCommand=COMMAND"
                    ))));
                };
                hook.timeout_millis = Some(u64::from(seconds) * 1000);
            }
            ServiceSettingInput::StopGracePeriod(Some(seconds)) => {
                container.stop_timeout_secs = Some(i64::from(seconds));
            }
            ServiceSettingInput::StopSignal(Some(signal)) => {
                container.stop_signal = Some(signal.name().to_owned());
            }
            ServiceSettingInput::UpdateOrder(Some(order)) => {
                spec.update.order = Some(order.into());
            }
            ServiceSettingInput::SnapshotBeforeStart(names) => {
                spec.update.snapshot_before_start = names;
            }
            ServiceSettingInput::PreDeployCommand(None)
            | ServiceSettingInput::PreDeployTimeout(None)
            | ServiceSettingInput::StopGracePeriod(None)
            | ServiceSettingInput::StopSignal(None)
            | ServiceSettingInput::UpdateOrder(None) => self.unset(spec)?,
            other => unreachable!("{self} reads as itself, not {other:?}"),
        }
        Ok(())
    }

    /// Put this Setting back to its default, as a Deploy of the unset setting writes it.
    fn unset(&self, spec: &mut RequestedServiceSpec) -> Result<(), Error> {
        let container = &mut spec.container;
        match self {
            Self::Healthcheck => container.healthcheck = Some(HealthcheckSpec::Disabled),
            Self::CpuLimit => container.resources.cpu_nanos = None,
            Self::MemLimit => container.resources.memory_bytes = None,
            Self::RestartPolicy => container.restart = RestartPolicy::UnlessStopped,
            Self::MaxRetries => {
                if let RestartPolicy::OnFailure {
                    maximum_retry_count,
                } = &mut container.restart
                {
                    *maximum_retry_count = Some(i64::from(config::default_max_retries()));
                }
            }
            Self::PreDeployCommand => spec.pre_deploy = None,
            Self::PreDeployTimeout => {
                if let Some(hook) = &mut spec.pre_deploy {
                    hook.timeout_millis = None;
                }
            }
            // A Service that never had a grace period already stops with the default.
            Self::StopGracePeriod => {
                if container.stop_timeout_secs.is_some() {
                    container.stop_timeout_secs =
                        Some(i64::from(config::STOP_GRACE_PERIOD_DEFAULT));
                }
            }
            // Auto: SIGTERM when the start command replaces the image's entrypoint.
            Self::StopSignal => {
                container.stop_signal = match container.entrypoint.is_empty() {
                    true => None,
                    false => container.default_stop_signal().map(str::to_owned),
                };
            }
            Self::UpdateOrder => spec.update.order = None,
            Self::SnapshotBeforeStart => spec.update.snapshot_before_start = Vec::new(),
            Self::Image | Self::Command | Self::Entrypoint | Self::Replicas | Self::Var(_) => {
                unreachable!("{self} unsets itself")
            }
        }
        Ok(())
    }

    /// The Setting's value on `spec`, as `get` shows it and `set` takes it back. A Sealed
    /// value shows only that it is one.
    pub(crate) fn shown(&self, spec: &RequestedServiceSpec) -> Value {
        let container = &spec.container;
        match self {
            Self::Image => json!(container.image),
            Self::Command => json!(container.command),
            Self::Entrypoint => json!(container.entrypoint),
            Self::Replicas => match (&spec.mode, spec.regions.is_empty(), spec.rows.is_empty()) {
                (_, _, false) => json!(spec.rows),
                (_, false, true) => json!(spec.regions),
                (ServiceMode::Replicated { replicas }, true, true) => json!(replicas),
                (ServiceMode::Global, true, true) => json!("global"),
            },
            Self::Healthcheck => container
                .healthcheck
                .as_ref()
                .map_or(Value::Null, shown_check),
            Self::CpuLimit => {
                json!((container.resources.cpu_nanos).map(|nanos| nanos.get() as f64 / 1e9))
            }
            Self::MemLimit => {
                json!((container.resources.memory_bytes).map(|bytes| bytes.get() as f64 / 1e9))
            }
            Self::RestartPolicy => json!(match container.restart {
                RestartPolicy::No => "no",
                RestartPolicy::Always => "always",
                RestartPolicy::UnlessStopped => "unless-stopped",
                RestartPolicy::OnFailure { .. } => "on-failure",
            }),
            Self::MaxRetries => match container.restart {
                RestartPolicy::OnFailure {
                    maximum_retry_count,
                } => json!(maximum_retry_count),
                RestartPolicy::No | RestartPolicy::Always | RestartPolicy::UnlessStopped => {
                    Value::Null
                }
            },
            Self::PreDeployCommand => {
                spec.pre_deploy
                    .as_ref()
                    .map_or(Value::Null, |hook| match hook.command.as_slice() {
                        [shell, flag, line] if shell == "/bin/sh" && flag == "-c" => json!(line),
                        args => json!(args),
                    })
            }
            Self::PreDeployTimeout => json!(
                (spec.pre_deploy.as_ref())
                    .and_then(|hook| hook.timeout_millis)
                    .map(|millis| millis / 1000)
            ),
            Self::StopGracePeriod => json!(container.stop_timeout_secs),
            Self::StopSignal => json!(container.stop_signal),
            Self::UpdateOrder => json!(spec.update.order.map(|order| match order {
                UpdateOrder::StartFirst => "start-first",
                UpdateOrder::StopFirst => "stop-first",
                UpdateOrder::Rolling => "rolling",
            })),
            Self::SnapshotBeforeStart => json!(spec.update.snapshot_before_start),
            Self::Var(key) => container
                .environment
                .get(key)
                .map_or(Value::Null, shown_var),
        }
    }
}

pub(crate) fn shown_var(value: &EnvValue) -> Value {
    match value.text() {
        Some(text) => json!(text),
        None => json!({ "secret": true }),
    }
}

/// A check as `healthcheck` takes it: a path, a command, or the spec's own form.
fn shown_check(check: &HealthcheckSpec) -> Value {
    match check {
        HealthcheckSpec::Disabled => json!("off"),
        HealthcheckSpec::Http(check) => json!({
            "path": check.path,
            "port": check.port,
            "timeoutSeconds": check.timeout_seconds,
        }),
        HealthcheckSpec::Configured(configured) => {
            let command = match configured.test.as_slice() {
                [kind, line] if kind == "CMD-SHELL" => Some(json!(line)),
                [kind, args @ ..] if kind == "CMD" => Some(json!(args)),
                _ => None,
            };
            match (command, configured.deadline_millis) {
                (Some(command), Some(deadline)) => {
                    json!({ "command": command, "timeoutSeconds": deadline / 1000 })
                }
                _ => json!(configured),
            }
        }
    }
}

/// Every Setting `get SERVICE` shows, with its value.
pub(crate) fn every(spec: &RequestedServiceSpec) -> Vec<(Setting, Value)> {
    (NAMED.iter().map(|(_, setting)| setting.clone()))
        .chain(spec.container.environment.keys().cloned().map(Setting::Var))
        .map(|setting| {
            let value = setting.shown(spec);
            (setting, value)
        })
        .collect()
}

/// The ports the Service's domains send traffic to.
fn routed(spec: &RequestedServiceSpec) -> Vec<std::num::NonZeroU16> {
    (spec.ports.iter())
        .filter_map(|port| match port {
            ployz_core::PortPublication::Ingress { container_port, .. } => Some(*container_port),
            ployz_core::PortPublication::Host { .. } => None,
        })
        .collect()
}

/// An HTTP check on `port`, chosen by the rule a Deploy of the setting uses. A check that
/// reads PORT on a Service without one sets it to the port probed, as that Deploy does.
fn put_http_check(
    spec: &mut RequestedServiceSpec,
    path: String,
    port: Option<u16>,
    timeout_seconds: u16,
) -> Result<(), Error> {
    let (port, reads) =
        http_healthcheck_port(port, &routed(spec), &spec.container.environment).map_err(
            |_| {
                Error::usage(format!(
                    "{}.healthcheck needs a port: give one, as in {{\"path\":\"/health\",\"port\":3000}}, or set PORT to 1 to 65535.",
                    spec.name
                ))
            },
        )?;
    if reads {
        (spec.container.environment)
            .entry("PORT".into())
            .or_insert_with(|| EnvValue::Text(port.to_string()));
    }
    spec.container.healthcheck = Some(HealthcheckSpec::Http(HttpHealthcheck {
        path,
        port,
        timeout_seconds,
    }));
    Ok(())
}

/// The HTTP check of `spec` that probes the port PORT gives it, so a new PORT moves it.
pub(crate) fn check_reading_port(spec: &RequestedServiceSpec) -> Option<(String, u16)> {
    let Some(HealthcheckSpec::Http(check)) = &spec.container.healthcheck else {
        return None;
    };
    let (port, reads) =
        http_healthcheck_port(None, &routed(spec), &spec.container.environment).ok()?;
    (reads && port == check.port).then(|| (check.path.clone(), check.timeout_seconds))
}

/// A start command or entrypoint, split as a shell would. Unset is an empty one, the image's own.
fn words(to: Option<String>) -> Result<Vec<String>, Error> {
    match to {
        None => Ok(Vec::new()),
        Some(text) => shell_words::split(&text).map_err(Error::from),
    }
}

fn is_number(text: &str) -> bool {
    text.trim().parse::<f64>().is_ok()
}

/// A memory size with its unit, such as 512MB or 2GiB, in GB.
fn gigabytes(size: &str) -> Option<f64> {
    let size = size.trim();
    let split = size.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = size.split_at(split);
    let number: f64 = number.trim().parse().ok()?;
    let bytes = match unit {
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "MiB" => 1_048_576.0,
        "GiB" => 1_073_741_824.0,
        "TiB" => 1_099_511_627_776.0,
        _ => return None,
    };
    Some(number * bytes / 1e9)
}

/// Write a replica count, `global`, counts by region like `{"fsn":2}` or rows into `spec`.
fn replicas(spec: &mut RequestedServiceSpec, text: &str) -> Result<(), Error> {
    let service = spec.name.clone();
    if text == "global" {
        spec.mode = ServiceMode::Global;
        spec.regions.clear();
        spec.rows.clear();
        return Ok(());
    }
    let refused = || {
        Error::usage(format!(
            "{service}.replicas is a count from 1 to 50, global for one on every Server, or counts by region like {{\"fsn\":2}}."
        ))
    };
    let value: Value = serde_json::from_str(text).map_err(|_| refused())?;
    let ServiceSettingInput::Replicas(authored) =
        ServiceSettingInput::parse(json!({ "field": "replicas", "value": value }))
            .map_err(|_| refused())?
    else {
        unreachable!("replicas read as replicas")
    };
    let total = NonZeroU32::new(authored.total()).ok_or_else(refused)?;
    let kept = Region::kept_in(&spec.placement, &spec.regions);
    match authored {
        config::Replicas::Count(_) if spec.regions.is_empty() && spec.rows.is_empty() => {}
        // A count keeps the Service in the one region it runs in.
        config::Replicas::Count(_) => {
            let regions: Vec<&Region> = (spec.regions.keys())
                .chain(spec.rows.iter().map(|row| &row.region))
                .collect();
            if regions.iter().any(|region| Some(*region) != kept.as_ref()) {
                return Err(Error::usage(format!(
                    "{service} runs replicas in more than one region; give a count for each, like {{\"fsn\":2,\"nbg\":1}}."
                )));
            }
            spec.rows.clear();
            Region::keep(kept.as_ref(), &mut spec.placement, &mut spec.regions);
            if let Some(count) = spec.regions.values_mut().next() {
                *count = total;
            }
        }
        by_region @ (config::Replicas::PerRegion(_) | config::Replicas::Rows(_)) => {
            let (_, regions, rows) = lower_placement(&by_region, &kept.unwrap_or_default());
            spec.placement
                .constraints
                .retain(|constraint| Region::required_by(constraint).is_none());
            spec.regions = regions;
            spec.rows = rows;
        }
    }
    spec.mode = ServiceMode::Replicated { replicas: total };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> RequestedServiceSpec {
        serde_json::from_value(json!({
            "name": "web",
            "mode": {"mode": "replicated", "replicas": 2},
            "container": {
                "image": "nginx:1.28-alpine",
                "command": ["nginx", "-g", "daemon off;"],
                "environment": {"LOG_LEVEL": "info"},
                "pull_policy": "missing",
                "restart": {"name": "unless-stopped"},
            },
        }))
        .unwrap()
    }

    fn written(setting: &str, to: To) -> Result<RequestedServiceSpec, Error> {
        let mut spec = spec();
        let address = Address::parse(&format!("web.{setting}"))?;
        address.setting.unwrap().write(&mut spec, to)?;
        Ok(spec)
    }

    fn set(setting: &str, text: &str) -> RequestedServiceSpec {
        written(setting, To::Text(text.into())).unwrap()
    }

    #[test]
    fn a_path_names_its_service_and_setting_and_a_dotted_key_stays_whole() {
        assert_eq!(
            Address::parse("web.env.app.mode").unwrap(),
            Address {
                service: "web".into(),
                setting: Some(Setting::Var("app.mode".into())),
            }
        );
        assert_eq!(Address::parse("web").unwrap().setting, None);
        for refused in [
            "web.domains",
            "web.env.",
            ".image",
            "web.Image",
            "web.cpulimit",
        ] {
            assert!(Address::parse(refused).is_err(), "{refused}");
        }
        for (name, _) in NAMED {
            let parsed = Address::parse(&format!("web.{name}")).unwrap();
            assert_eq!(parsed.setting.unwrap().to_string(), name);
        }
    }

    #[test]
    fn each_setting_writes_its_value_into_the_spec() {
        assert_eq!(
            set("command", "nginx -c '/etc/a b.conf'").container.command,
            ["nginx", "-c", "/etc/a b.conf"]
        );
        assert_eq!(set("replicas", "global").mode, ServiceMode::Global);
        let limited = set("cpuLimit", "1.5");
        assert_eq!(
            limited.container.resources.cpu_nanos.map(CpuNanos::get),
            Some(1_500_000_000)
        );
        for (size, bytes) in [
            ("2", 2_000_000_000),
            ("512MiB", 536_870_912),
            ("0.5GB", 500_000_000),
        ] {
            assert_eq!(
                set("memLimit", size)
                    .container
                    .resources
                    .memory_bytes
                    .map(ByteQuantity::get),
                Some(bytes),
                "{size}"
            );
        }
        let checked = set("healthcheck", "/health");
        assert_eq!(
            checked.container.environment.get("PORT"),
            Some(&EnvValue::Text("8080".into()))
        );
        assert_eq!(
            checked.container.healthcheck,
            Some(HealthcheckSpec::Http(HttpHealthcheck {
                path: "/health".into(),
                port: std::num::NonZeroU16::new(8080).unwrap(),
                timeout_seconds: 300,
            }))
        );
        let command = set(
            "healthcheck",
            r#"{"command":"pg_isready","timeoutSeconds":60}"#,
        );
        assert_eq!(
            Setting::Healthcheck.shown(&command),
            json!({"command": "pg_isready", "timeoutSeconds": 60})
        );
        assert_eq!(
            set("restartPolicy", "on-failure").container.restart,
            RestartPolicy::OnFailure {
                maximum_retry_count: Some(10)
            }
        );
        assert_eq!(
            set("stopSignal", "int").container.stop_signal.as_deref(),
            Some("SIGINT")
        );
        assert_eq!(
            set("stopGracePeriod", "120").container.stop_timeout_secs,
            Some(120)
        );
        let hook = set("preDeployCommand", "npm run migrate")
            .pre_deploy
            .unwrap();
        assert_eq!(
            hook.command.as_slice(),
            ["/bin/sh", "-c", "npm run migrate"]
        );
        assert_eq!(
            set("updateOrder", "stop-first").update.order,
            Some(UpdateOrder::StopFirst)
        );
        assert_eq!(
            set("snapshotBeforeStart", "db, cache")
                .update
                .snapshot_before_start,
            [
                ServiceName::parse("cache").unwrap(),
                ServiceName::parse("db").unwrap()
            ]
        );
    }

    /// The check and PORT a Deploy of the authored healthcheck runs, as Cloud lowered it.
    fn lowered(env: Value) -> (Value, Value) {
        let intent = config::lower_deployment(
            serde_json::from_value(json!({
                "namespace": "production",
                "snapshots": [{
                    "config": {
                        "version": 2, "privateDns": "web",
                        "source": {"version": 1, "type": "image", "image": "nginx:1.29-alpine", "credentials": {"type": "none"}},
                        "healthcheck": {"type": "http", "path": "/health", "timeoutSeconds": 10},
                        "restartPolicy": "unless-stopped",
                    },
                    "resolvedEnv": env,
                }],
            }))
            .unwrap(),
        )
        .unwrap();
        let intent = serde_json::to_value(intent).unwrap();
        let at = |path: &str| intent.pointer(path).cloned().unwrap_or(Value::Null);
        (
            at("/target/0/container/healthcheck"),
            at("/target/0/container/environment/PORT"),
        )
    }

    #[test]
    fn an_http_check_probes_the_port_a_deploy_of_it_would_whichever_is_set_first() {
        let check = r#"{"path":"/health","timeoutSeconds":10}"#;
        let ran = |spec: &RequestedServiceSpec| {
            (
                json!(spec.container.healthcheck),
                json!(spec.container.environment.get("PORT")),
            )
        };
        let mut alone = draft(&ServiceName::parse("web").unwrap(), "nginx:1.29-alpine");
        Setting::Healthcheck
            .write(&mut alone, To::Text(check.into()))
            .unwrap();
        assert_eq!(ran(&alone), lowered(json!({})));
        let mut port_after = alone.clone();
        Setting::Var("PORT".into())
            .write(&mut port_after, To::Text("3000".into()))
            .unwrap();
        assert_eq!(ran(&port_after), lowered(json!({"PORT": "3000"})));
        let mut port_first = draft(&ServiceName::parse("web").unwrap(), "nginx:1.29-alpine");
        Setting::Var("PORT".into())
            .write(&mut port_first, To::Text("3000".into()))
            .unwrap();
        Setting::Healthcheck
            .write(&mut port_first, To::Text(check.into()))
            .unwrap();
        assert_eq!(ran(&port_first), ran(&port_after));
    }

    #[test]
    fn each_shown_value_sets_the_same_spec_again() {
        let mut spec = spec();
        for (setting, text) in [
            (
                "healthcheck",
                r#"{"command":["pg_isready","-q"],"timeoutSeconds":45}"#,
            ),
            ("cpuLimit", "0.25"),
            ("memLimit", "1.5"),
            ("restartPolicy", "on-failure"),
            ("maxRetries", "3"),
            ("preDeployCommand", "npm run migrate"),
            ("preDeployTimeout", "900"),
            ("stopGracePeriod", "90"),
            ("stopSignal", "SIGQUIT"),
            ("updateOrder", "rolling"),
            ("replicas", r#"{"fsn":2,"nbg":1}"#),
        ] {
            let setting = Address::parse(&format!("web.{setting}"))
                .unwrap()
                .setting
                .unwrap();
            setting.write(&mut spec, To::Text(text.into())).unwrap();
            let shown = setting.shown(&spec);
            let text = match &shown {
                Value::String(text) => text.clone(),
                other @ (Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::Array(_)
                | Value::Object(_)) => other.to_string(),
            };
            let mut again = spec.clone();
            setting.write(&mut again, To::Text(text)).unwrap();
            assert_eq!(again, spec, "{setting} shown as {shown}");
        }
    }

    /// `cpuLimit` and `memLimit` share one edit, so the second must keep the first.
    #[test]
    fn two_settings_of_one_edit_stage_together_and_a_return_unstages() {
        let base = spec();
        let id = ServiceId::parse("a".repeat(32)).unwrap();
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        let mut stage = |setting: Setting, to: To| {
            let was = with_staged(&base, &patch, id);
            for edit in setting.edits(&was, to).unwrap() {
                patch.stage(id, base.name.clone(), edit);
            }
            patch.clone()
        };
        stage(Setting::CpuLimit, To::Text("2".into()));
        let both = stage(Setting::MemLimit, To::Text("1".into()));
        let Some(ServiceChange::Edit { edits, .. }) = both.services().get(&id) else {
            panic!("an edit staged");
        };
        let [Edit::Resources(change)] = &edits[..] else {
            panic!("one resources edit: {edits:?}");
        };
        assert_eq!(change.from, base.container.resources);
        assert!(change.to.cpu_nanos.is_some() && change.to.memory_bytes.is_some());
        stage(Setting::CpuLimit, To::Unset);
        let back = stage(Setting::MemLimit, To::Unset);
        assert!(back.services().is_empty(), "{back:?}");
    }

    #[test]
    fn replicas_by_region_drop_the_region_constraint_and_a_count_keeps_one_region() {
        let mut spec = spec();
        let eu = Region::parse("eu").unwrap();
        spec.placement.constraints.insert(eu.constraint());
        Setting::Replicas
            .write(&mut spec, To::Text(r#"{"fsn":2,"nbg":1}"#.into()))
            .unwrap();
        assert!(spec.placement.constraints.is_empty());
        assert_eq!(spec.regions.len(), 2);
        assert_eq!(
            spec.mode,
            ServiceMode::Replicated {
                replicas: NonZeroU32::new(3).unwrap()
            }
        );
        assert!(
            Setting::Replicas
                .write(&mut spec, To::Text("4".into()))
                .is_err()
        );
        Setting::Replicas
            .write(&mut spec, To::Text(r#"{"fsn":2}"#.into()))
            .unwrap();
        Setting::Replicas
            .write(&mut spec, To::Text("5".into()))
            .unwrap();
        let fsn = Region::parse("fsn").unwrap();
        assert_eq!(spec.regions, [(fsn, NonZeroU32::new(5).unwrap())].into());
        assert_eq!(
            spec.mode,
            ServiceMode::Replicated {
                replicas: NonZeroU32::new(5).unwrap()
            }
        );
    }

    #[test]
    fn values_no_setting_takes_are_refused() {
        for (setting, to) in [
            ("image", To::Unset),
            ("replicas", To::Text("0".into())),
            ("replicas", To::Text("51".into())),
            ("image", To::Sealed(EnvValue::Text("x".into()))),
            ("command", To::Text("unclosed 'quote".into())),
            ("cpuLimit", To::Text("65".into())),
            ("memLimit", To::Text("lots".into())),
            ("restartPolicy", To::Text("sometimes".into())),
            ("stopSignal", To::Text("SIGKILL".into())),
            ("stopGracePeriod", To::Text("601".into())),
            ("healthcheck", To::Text("health".into())),
            ("updateOrder", To::Text("fastest".into())),
            // Retries count only under on-failure, and a timeout needs a pre-deploy command.
            ("maxRetries", To::Text("3".into())),
            ("preDeployTimeout", To::Text("60".into())),
        ] {
            assert!(written(setting, to).is_err(), "{setting}");
        }
    }
}
