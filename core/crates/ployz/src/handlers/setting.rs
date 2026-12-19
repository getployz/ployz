//! The Settings of a Service a command stages, by path: `web.image`, `web.command`,
//! `web.entrypoint`, `web.replicas` and `web.env.KEY`. Each becomes one Patch edit from the
//! value the Service runs to the new one.

use std::num::NonZeroU32;

use ployz_core::authority::deploy::pins_tag;
use ployz_core::patch::{Change, Edit, Replicas};
use ployz_core::{EnvValue, Hint, RequestedServiceSpec, ServiceMode};
use serde_json::{Value, json};

use super::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Setting {
    Image,
    Command,
    Entrypoint,
    Replicas,
    Var(String),
}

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

const SETTINGS: [&str; 5] = ["image", "command", "entrypoint", "replicas", "env.KEY"];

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
            .map(|setting| match setting {
                "image" => Ok(Setting::Image),
                "command" => Ok(Setting::Command),
                "entrypoint" => Ok(Setting::Entrypoint),
                "replicas" => Ok(Setting::Replicas),
                _ => match setting.strip_prefix("env.") {
                    Some(key) if !key.is_empty() => Ok(Setting::Var(key.to_owned())),
                    _ => Err(Error::usage(format!(
                        "{service} has no Setting {setting} that Ployz stages."
                    ))
                    .hint(Hint::Valid(
                        SETTINGS
                            .iter()
                            .map(|name| format!("{service}.{name}"))
                            .collect(),
                    ))),
                },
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
        match self {
            Self::Image => formatter.write_str("image"),
            Self::Command => formatter.write_str("command"),
            Self::Entrypoint => formatter.write_str("entrypoint"),
            Self::Replicas => formatter.write_str("replicas"),
            Self::Var(key) => write!(formatter, "env.{key}"),
        }
    }
}

impl Setting {
    /// The edit that moves this Setting of `spec` to `to`.
    pub(crate) fn edit(&self, spec: &RequestedServiceSpec, to: To) -> Result<Edit, Error> {
        let container = &spec.container;
        let service = &spec.name;
        Ok(match (self, to) {
            (Self::Var(key), to) => Edit::Var {
                key: key.clone(),
                from: container.environment.get(key).cloned(),
                to: match to {
                    To::Text(text) => Some(EnvValue::Text(text)),
                    To::Sealed(value) => Some(value),
                    To::Unset => None,
                },
            },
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
            (Self::Image, To::Text(image)) => {
                if image.trim().is_empty() {
                    return Err(Error::usage(
                        "An image needs a name, like nginx:1.29-alpine.",
                    ));
                }
                // The tag a Server runs pinned is no change.
                let to = match pins_tag(&image, &container.image) {
                    true => container.image.clone(),
                    false => image,
                };
                Edit::Image(Change {
                    from: container.image.clone(),
                    to,
                })
            }
            (Self::Command, to) => Edit::Command(Change {
                from: container.command.clone(),
                to: words(to)?,
            }),
            (Self::Entrypoint, to) => Edit::Entrypoint(Change {
                from: container.entrypoint.clone(),
                to: words(to)?,
            }),
            (Self::Replicas, To::Text(count)) => {
                if !spec.regions.is_empty() || !spec.rows.is_empty() {
                    return Err(Error::usage(format!(
                        "{service} sets its replicas by region, so one count can't replace them."
                    )));
                }
                Edit::Replicas(Change {
                    from: Replicas::of(spec),
                    to: Replicas {
                        mode: replicas(&count)?,
                        regions: std::collections::BTreeMap::new(),
                        rows: Vec::new(),
                    },
                })
            }
        })
    }

    /// The Setting's value on `spec`, as `get` shows it. A Sealed value shows only that it
    /// is one.
    pub(crate) fn shown(&self, spec: &RequestedServiceSpec) -> Value {
        let container = &spec.container;
        match self {
            Self::Image => json!(container.image),
            Self::Command => json!(container.command),
            Self::Entrypoint => json!(container.entrypoint),
            Self::Replicas => match spec.mode {
                ServiceMode::Replicated { replicas } => json!(replicas),
                ServiceMode::Global => json!("global"),
            },
            Self::Var(key) => container
                .environment
                .get(key)
                .map_or(Value::Null, shown_var),
        }
    }
}

/// `value` as a person reads it: its text, with each Sealed part shown as `secret` says.
pub(crate) fn rendered(
    value: &EnvValue,
    secret: &dyn Fn(&ployz_core::SealedValue) -> String,
) -> String {
    match value {
        EnvValue::Text(text) => text.clone(),
        EnvValue::Sealed(part) => secret(part),
        EnvValue::Template(template) => (template.template.iter())
            .map(|part| match part {
                ployz_core::EnvPart::Text(text) => text.clone(),
                ployz_core::EnvPart::Sealed(part) => secret(part),
            })
            .collect(),
    }
}

pub(crate) fn shown_var(value: &EnvValue) -> Value {
    match value.text() {
        Some(text) => json!(text),
        None => json!({ "secret": true }),
    }
}

/// Every Setting `get SERVICE` shows, with its value.
pub(crate) fn every(spec: &RequestedServiceSpec) -> Vec<(Setting, Value)> {
    let mut settings: Vec<Setting> = vec![
        Setting::Image,
        Setting::Command,
        Setting::Entrypoint,
        Setting::Replicas,
    ];
    settings.extend(spec.container.environment.keys().cloned().map(Setting::Var));
    settings
        .into_iter()
        .map(|setting| {
            let value = setting.shown(spec);
            (setting, value)
        })
        .collect()
}

/// A start command or entrypoint, split as a shell would. Unset is an empty one, the image's own.
fn words(to: To) -> Result<Vec<String>, Error> {
    match to {
        To::Unset => Ok(Vec::new()),
        To::Text(text) => shell_words::split(&text).map_err(Error::from),
        To::Sealed(_) => unreachable!("refused before"),
    }
}

fn replicas(count: &str) -> Result<ServiceMode, Error> {
    if count == "global" {
        return Ok(ServiceMode::Global);
    }
    count
        .parse::<NonZeroU32>()
        .map(|replicas| ServiceMode::Replicated { replicas })
        .map_err(|_| {
            Error::usage("Replicas are a count of at least 1, or global for one on every Server.")
        })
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
        for refused in ["web.domains", "web.env.", ".image", "web.Image"] {
            assert!(Address::parse(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn each_edit_moves_from_what_the_service_runs() {
        let spec = spec();
        let edit = |setting: Setting, to: To| setting.edit(&spec, to).unwrap();
        assert_eq!(
            edit(
                Setting::Command,
                To::Text("nginx -c '/etc/a b.conf'".into())
            ),
            Edit::Command(Change {
                from: vec!["nginx".into(), "-g".into(), "daemon off;".into()],
                to: vec!["nginx".into(), "-c".into(), "/etc/a b.conf".into()],
            })
        );
        assert_eq!(
            edit(Setting::Var("LOG_LEVEL".into()), To::Unset),
            Edit::Var {
                key: "LOG_LEVEL".into(),
                from: Some(EnvValue::Text("info".into())),
                to: None,
            }
        );
        let Edit::Replicas(change) = edit(Setting::Replicas, To::Text("global".into())) else {
            panic!("a replicas edit");
        };
        assert_eq!(change.to.mode, ServiceMode::Global);
    }

    #[test]
    fn edits_no_setting_takes_are_refused() {
        let mut spec = spec();
        for (setting, to) in [
            (Setting::Image, To::Unset),
            (Setting::Replicas, To::Text("0".into())),
            (Setting::Image, To::Sealed(EnvValue::Text("x".into()))),
            (Setting::Command, To::Text("unclosed 'quote".into())),
        ] {
            assert!(setting.edit(&spec, to).is_err(), "{setting}");
        }
        spec.regions.insert(
            ployz_core::Region::parse("eu").unwrap(),
            NonZeroU32::new(2).unwrap(),
        );
        assert!(Setting::Replicas.edit(&spec, To::Text("3".into())).is_err());
    }
}
