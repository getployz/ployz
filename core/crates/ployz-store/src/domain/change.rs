//! Staged domain changes read off the review rows that store them, so no surface
//! names the fields domains are stored in.

use std::collections::BTreeMap;
use std::fmt;

use ployz_core::config::{
    ServiceManagedHostname, ServiceRoute, ServiceRouteLogin, ServiceSettingChange,
};
use serde::Deserialize;
use serde_json::Value;

/// What happens to one domain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DomainEdit {
    /// The container port it reaches; `None` follows the container's `PORT`.
    Added {
        port: Option<u16>,
    },
    Removed,
    Repointed {
        to: Option<u16>,
    },
    LoginRequired(ServiceRouteLogin),
    LoginChanged(ServiceRouteLogin),
    LoginRemoved,
}

/// One domain a staged change adds, removes, repoints or puts behind a Ployz login.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DomainChange {
    /// Its full hostname; a generated domain without a known Cluster Domain reads
    /// `PREFIX.<cluster domain>`.
    pub domain: String,
    pub edit: DomainEdit,
}

impl DomainChange {
    /// The domain changes a review row stages, or `None` when it stores no domain.
    #[must_use]
    pub fn of(row: &ServiceSettingChange) -> Option<Vec<Self>> {
        let (_, field) = row.path.split_once('.')?;
        let read: fn(&Value) -> Domains = if field == "managedHostnames" {
            |value| {
                Option::<Vec<ServiceManagedHostname>>::deserialize(value)
                    .ok()
                    .flatten()
                    .into_iter()
                    .flatten()
                    .map(|one| (one.prefix, (one.target_port, one.login)))
                    .collect()
            }
        } else if field.starts_with("routes.") {
            |value| {
                Option::<ServiceRoute>::deserialize(value)
                    .ok()
                    .flatten()
                    .map(|one| (one.hostname, (one.target_port, one.login)))
                    .into_iter()
                    .collect()
            }
        } else {
            return None;
        };
        let named = |domains: Domains| -> Domains {
            if field != "managedHostnames" {
                return domains;
            }
            domains
                .into_iter()
                .map(|(prefix, reached)| {
                    let hostname = row
                        .hostnames
                        .as_ref()
                        .and_then(|hostnames| hostnames.get(&prefix).cloned())
                        .unwrap_or_else(|| format!("{prefix}.<cluster domain>"));
                    (hostname, reached)
                })
                .collect()
        };
        let before = named(read(&row.before));
        let after = named(read(&row.after));
        let removed = before
            .keys()
            .filter(|domain| !after.contains_key(*domain))
            .map(|domain| (domain, DomainEdit::Removed));
        let changed = after.iter().flat_map(|(domain, (port, login))| {
            let (moved, login) = match before.get(domain) {
                None => (
                    Some(DomainEdit::Added { port: *port }),
                    login.clone().map(DomainEdit::LoginRequired),
                ),
                Some((from, was)) => (
                    (from != port).then_some(DomainEdit::Repointed { to: *port }),
                    match (was, login) {
                        (None, Some(login)) => Some(DomainEdit::LoginRequired(login.clone())),
                        (Some(_), None) => Some(DomainEdit::LoginRemoved),
                        (Some(was), Some(login)) if was != login => {
                            Some(DomainEdit::LoginChanged(login.clone()))
                        }
                        (Some(_), Some(_)) | (None, None) => None,
                    },
                ),
            };
            [moved, login]
                .into_iter()
                .flatten()
                .map(move |edit| (domain, edit))
        });
        Some(
            removed
                .chain(changed)
                .map(|(domain, edit)| Self {
                    domain: domain.clone(),
                    edit,
                })
                .collect(),
        )
    }
}

type Domains = BTreeMap<String, (Option<u16>, Option<ServiceRouteLogin>)>;

impl fmt::Display for DomainChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let domain = &self.domain;
        match &self.edit {
            DomainEdit::Added { port: None } => write!(f, "added {domain}"),
            DomainEdit::Added { port: Some(port) } => write!(f, "added {domain} on port {port}"),
            DomainEdit::Removed => write!(f, "removed {domain}"),
            DomainEdit::Repointed { to: None } => write!(f, "{domain} now follows PORT"),
            DomainEdit::Repointed { to: Some(port) } => {
                write!(f, "{domain} now reaches port {port}")
            }
            DomainEdit::LoginRequired(login) => {
                write!(f, "{domain} requires {}", LoginShown(login))
            }
            DomainEdit::LoginChanged(login) => {
                write!(f, "{domain} now requires {}", LoginShown(login))
            }
            DomainEdit::LoginRemoved => write!(f, "{domain} no longer requires Ployz login"),
        }
    }
}

/// A domain's Ployz login as people read it: `Ployz login, except /webhook/*, and sends
/// who signed in as X-WEBAUTH-USER`.
pub struct LoginShown<'a>(pub &'a ServiceRouteLogin);

impl fmt::Display for LoginShown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ServiceRouteLogin {
            open,
            only,
            user_header,
        } = self.0;
        f.write_str("Ployz login")?;
        if !open.is_empty() {
            write!(f, ", except {}", open.join(", "))?;
        }
        if !only.is_empty() {
            write!(f, ", only {}", only.join(", "))?;
        }
        if let Some(header) = user_header {
            write!(f, ", and sends who signed in as {header}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::config::ServiceSettingChange;
    use serde_json::{Value, json};

    use super::DomainChange;

    fn row(path: &str, before: Value, after: Value) -> ServiceSettingChange {
        serde_json::from_value(json!({
            "path": path,
            "kind": "update",
            "before": before,
            "after": after,
            "canRestore": false,
        }))
        .unwrap()
    }

    fn lines(row: &ServiceSettingChange) -> Vec<String> {
        DomainChange::of(row)
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn generated_domains_read_by_their_full_hostname() {
        let mut row = row(
            "web.managedHostnames",
            json!([{ "prefix": "web", "targetPort": null }, { "prefix": "old", "targetPort": 80 }]),
            json!([{ "prefix": "web", "targetPort": 3000 }, { "prefix": "shop", "targetPort": null }]),
        );
        row.hostnames = Some(
            [
                ("old", "old.acme.ployz.app"),
                ("shop", "shop.acme.ployz.app"),
            ]
            .map(|(prefix, hostname)| (prefix.to_owned(), hostname.to_owned()))
            .into(),
        );
        assert_eq!(
            lines(&row),
            [
                "removed old.acme.ployz.app",
                "added shop.acme.ployz.app",
                "web.<cluster domain> now reaches port 3000",
            ]
        );
    }

    #[test]
    fn a_custom_domain_reads_by_hostname() {
        let route = json!({ "id": "r1", "hostname": "app.example.com", "targetPort": 8080 });
        let added = row("web.routes.r1", Value::Null, route.clone());
        assert_eq!(lines(&added), ["added app.example.com on port 8080"]);
        let removed = row("web.routes.r1", route, Value::Null);
        assert_eq!(lines(&removed), ["removed app.example.com"]);
    }

    #[test]
    fn a_new_service_has_no_domains_before() {
        let row = row(
            "web.managedHostnames",
            Value::Null,
            json!([{ "prefix": "web", "targetPort": null }]),
        );
        assert_eq!(lines(&row), ["added web.<cluster domain>"]);
    }

    #[test]
    fn a_login_reads_as_what_visitors_pass() {
        let route = |login: Value| json!({ "id": "r1", "hostname": "grafana.acme.com", "targetPort": 3000, "login": login });
        let open = json!({ "open": ["/webhook/*", "/api/health"], "userHeader": "X-WEBAUTH-USER" });
        let only = json!({ "only": ["/ghost/*"] });
        let added = row("grafana.routes.r1", Value::Null, route(open.clone()));
        assert_eq!(
            lines(&added),
            [
                "added grafana.acme.com on port 3000",
                "grafana.acme.com requires Ployz login, except /webhook/*, /api/health, and sends who signed in as X-WEBAUTH-USER",
            ]
        );
        let required = row("grafana.routes.r1", route(Value::Null), route(json!({})));
        assert_eq!(lines(&required), ["grafana.acme.com requires Ployz login"]);
        let changed = row("grafana.routes.r1", route(open.clone()), route(only));
        assert_eq!(
            lines(&changed),
            ["grafana.acme.com now requires Ployz login, only /ghost/*"]
        );
        let removed = row("grafana.routes.r1", route(open), route(Value::Null));
        assert_eq!(
            lines(&removed),
            ["grafana.acme.com no longer requires Ployz login"]
        );
    }

    #[test]
    fn other_settings_are_no_domain() {
        let row = row("web.replicas", json!(1), json!(3));
        assert_eq!(DomainChange::of(&row), None);
    }
}
