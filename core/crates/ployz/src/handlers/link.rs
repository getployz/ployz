//! `ployz link` and `ployz ctx`: which Project and Environment a directory acts on, and
//! how commands reach the Servers.

use std::io;
use std::path::Path;

use clap::{ArgMatches, Command};
use serde::Serialize;

use super::place::scoped;
use super::{Error, config_path, leaf_matches};
use crate::cloud::login::{CredentialStore, Organization};
use crate::context::{Config, ConfigError, ContextError, select_connections};
use crate::scope::{Scope, acting_organization};
use crate::ui::{Fields, Next};

pub(super) fn link_command(command: Command) -> Command {
    scoped(command.about("Link this directory to a Project and Environment"))
}

pub(crate) fn scope(matches: &ArgMatches) -> Result<Scope, Error> {
    Scope::flags(matches)?.linked_here(&config_path(matches)?)
}

/// The scope, the acting Organization and how Servers are reached: `ployz ctx`.
pub(super) fn show(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    #[derive(Serialize)]
    struct Context<'a> {
        organization: Option<Organization>,
        credential: Option<&'static str>,
        #[serde(flatten)]
        scope: &'a Scope,
        servers: Servers,
    }
    let matches = leaf_matches(root);
    let config = config_path(matches)?;
    let scope = scope(matches)?;
    let organization = acting_organization(&config)?;
    let credential = if crate::agent_login::acting() {
        Some("agent")
    } else if crate::cloud::account::env_token().is_some() {
        Some("token")
    } else {
        organization.as_ref().map(|_| "device")
    };
    let context = Context {
        organization,
        credential,
        scope: &scope,
        servers: servers(matches, &config)?,
    };
    let hint = (context.credential.is_none() && context.servers.needs_login())
        .then(|| "ployz login".to_owned());
    // No Server reached blocks more than signing in does.
    let hint = context
        .servers
        .none
        .as_ref()
        .and_then(|(_, next)| next.clone())
        .or(hint);
    let project = match &scope.project {
        Some(project) => format!("{} ({})", project.name, project.source.as_str()),
        None => "(none)".to_owned(),
    };
    let environment = match (&scope.environment, &scope.project) {
        (Some(environment), _) => {
            format!("{} ({})", environment.name, environment.source.as_str())
        }
        (None, Some(_)) => "the Default Environment".to_owned(),
        (None, None) => "(none)".to_owned(),
    };
    let record = Fields::new()
        .field(
            "organization",
            context.organization.as_ref().map_or(
                if context.credential.is_none() {
                    "(none: not signed in)"
                } else {
                    "(the token's)"
                },
                |organization| organization.slug.as_str(),
            ),
        )
        .field("project", project)
        .field("environment", environment)
        .field("servers", context.servers.label());
    let followed = Next::new(&context, hint);
    let done = out.fields(&followed, &record)?;
    followed.say();
    Ok(done)
}

/// How live commands reach Servers.
#[derive(Serialize)]
struct Servers {
    /// `connect` (`--connect`), `context`, `cloud` (Server Access) or `local` (this host's daemon).
    via: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_socket_exists: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_socket_status: Option<LocalSocketStatus>,
    /// With `via` `none`, why, and the step the failing command names.
    #[serde(skip)]
    none: Option<(&'static str, Option<String>)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum LocalSocketStatus {
    Visible,
    Missing,
    PermissionDenied,
    Unknown,
}

impl Servers {
    fn local(result: io::Result<bool>) -> Self {
        // Absent when the probe failed: the socket may exist behind an unreadable directory.
        let exists = result.as_ref().ok().copied();
        let status = match result {
            Ok(true) => LocalSocketStatus::Visible,
            Ok(false) => LocalSocketStatus::Missing,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                LocalSocketStatus::PermissionDenied
            }
            Err(_) => LocalSocketStatus::Unknown,
        };
        Self {
            via: "local",
            context: None,
            local_socket_exists: exists,
            local_socket_status: Some(status),
            none: None,
        }
    }

    fn needs_login(&self) -> bool {
        matches!(
            self.local_socket_status,
            Some(
                LocalSocketStatus::Missing
                    | LocalSocketStatus::PermissionDenied
                    | LocalSocketStatus::Unknown
            )
        )
    }

    fn label(&self) -> String {
        if let Some((why, _)) = &self.none {
            return format!("(none: {why})");
        }
        if let Some(name) = &self.context {
            return format!("via context {name}");
        }
        match self.local_socket_status {
            Some(LocalSocketStatus::Missing) => "(none: no local daemon socket)".to_owned(),
            Some(LocalSocketStatus::PermissionDenied) => {
                "(none: can't read the local daemon socket; run with sudo or join the ployz group)"
                    .to_owned()
            }
            Some(LocalSocketStatus::Unknown) => {
                "(none: can't check the local daemon socket)".to_owned()
            }
            Some(LocalSocketStatus::Visible) | None => format!("via {}", self.via),
        }
    }
}

/// In `route::connect`'s order. A `--connect` target isn't echoed: it can carry a capability.
fn servers(matches: &ArgMatches, config: &Path) -> Result<Servers, Error> {
    let via = |via, context| Servers {
        via,
        context,
        local_socket_exists: None,
        local_socket_status: None,
        none: None,
    };
    let none = |why, next| Servers {
        via: "none",
        context: None,
        local_socket_exists: None,
        local_socket_status: None,
        none: Some((why, next)),
    };
    if crate::cli::connection(matches).is_some() {
        return Ok(via("connect", None));
    }
    if let Some(context) = matches.get_one::<String>("context") {
        return Ok(via("context", Some(context.clone())));
    }
    let token = crate::cloud::account::acts_with_token();
    if token || CredentialStore::beside(config).organization()?.is_some() {
        return Ok(via("cloud", None));
    }
    let local = ployz_core::MachineLayout::production().socket();
    let config = match Config::load(config) {
        Ok(config) => config,
        Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(Servers::local(local.try_exists()));
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(context) = config.current_context() {
        return Ok(via("context", Some(context.to_owned())));
    }
    // A config file sends commands to its current context, never the local socket, so
    // without one they reach no Server: say what they say.
    Ok(
        match select_connections(None, Some(&config), None, false, &local) {
            Err(ContextError::NoCurrentContext(_)) => none(
                "no current context",
                Some(
                    super::Rerun::then(matches, &["ctx", "use"])
                        .placeholder("context-name", "CONTEXT")
                        .line(),
                ),
            ),
            Err(ContextError::NoContexts(_)) => {
                none("no contexts", super::context::no_contexts_next(matches))
            }
            _ => Servers::local(local.try_exists()),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_socket_check_distinguishes_visibility_and_permission() {
        let cases = [
            (
                Ok(true),
                LocalSocketStatus::Visible,
                "via local",
                Some(true),
            ),
            (
                Ok(false),
                LocalSocketStatus::Missing,
                "(none: no local daemon socket)",
                Some(false),
            ),
            (
                Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                LocalSocketStatus::PermissionDenied,
                "(none: can't read the local daemon socket; run with sudo or join the ployz group)",
                None,
            ),
            (
                Err(io::Error::other("unavailable")),
                LocalSocketStatus::Unknown,
                "(none: can't check the local daemon socket)",
                None,
            ),
        ];
        for (result, status, label, exists) in cases {
            let servers = Servers::local(result);
            assert_eq!(servers.label(), label);
            assert_eq!(servers.needs_login(), exists != Some(true));
            let json = serde_json::to_value(&servers).unwrap();
            assert_eq!(
                json.pointer("/local_socket_exists"),
                exists.map(serde_json::Value::Bool).as_ref()
            );
            assert_eq!(
                json.pointer("/local_socket_status"),
                Some(&serde_json::to_value(status).unwrap())
            );
        }
    }
}
