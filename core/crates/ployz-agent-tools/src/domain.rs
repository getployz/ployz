use ployz_core::config::ServiceRouteLogin;
use ployz_core::{DomainPrefix, RpcErrorCode, ServiceName};
use serde_json::{Value, json};

use super::input::{HasPlace, tool_input};
use super::machine::{Cx, Effect, Stop, Tool};
use super::refusal::Refusal;
use ployz_store::catalog::NODE_NAME;
use ployz_store::{
    AddDomain, DestructiveKind, Domain, DomainAction, DomainName, DomainQuery, DomainRow,
    DomainStatus, DomainsQuery, DomainsView, Hostname, RemoveDomain, SetGeneratedDomain,
};

const HOSTNAME: &str = "^([A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?\\.)+[A-Za-z]{2,63}$";

/// A domain as a result shows it.
fn domain(domain: &Domain) -> Value {
    let (kind, prefix, hostname) = match &domain.name {
        DomainName::Generated { prefix, hostname } => {
            ("generated", Some(prefix.as_str()), hostname.as_deref())
        }
        DomainName::Custom { hostname } => ("custom", None, Some(hostname.as_str())),
    };
    json!({
        "service": domain.service,
        "kind": kind,
        "prefix": prefix,
        "hostname": hostname,
        "port": domain.port,
        "login": domain.login.as_ref().map(login),
    })
}

fn login(login: &ServiceRouteLogin) -> Value {
    json!({
        "open": login.open,
        "only": login.only,
        "user_header": login.user_header,
    })
}

/// A Ployz login visitors pass before they reach the domain.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoginInput {
    /// Paths open without the login, e.g. `/webhook/*`.
    #[serde(default)]
    open: Vec<String>,
    /// The only paths that need it. Not with open.
    #[serde(default)]
    only: Vec<String>,
    /// Header naming who signed in, e.g. `X-WEBAUTH-USER`.
    #[serde(default)]
    user_header: Option<String>,
}

impl From<LoginInput> for ServiceRouteLogin {
    fn from(input: LoginInput) -> Self {
        Self {
            open: input.open,
            only: input.only,
            user_header: input.user_header,
        }
    }
}

pub(crate) fn row(row: &DomainRow) -> Value {
    let status = match row.status {
        DomainStatus::Ready => "ready",
        DomainStatus::SettingUp => "setting_up",
        DomainStatus::NeedsAttention => "needs_attention",
    };
    json!({
        "domain": row.domain.shown(),
        "port": row.domain.port,
        "login": row.domain.login.as_ref().map(login),
        "status": status,
        "reason": row.reason,
        "dns": dns(row),
    })
}

/// The DNS records the member still has to create for `row`.
fn dns(row: &DomainRow) -> Vec<Value> {
    match &row.action {
        Some(DomainAction::Dns { records }) => records
            .iter()
            .map(|record| json!({ "type": record.kind.to_string(), "name": record.name, "value": record.value }))
            .collect(),
        Some(DomainAction::Deploy | DomainAction::AddServer) | None => Vec::new(),
    }
}

/// The row named `name`, refusing with the names there are.
fn find<'view>(view: &'view DomainsView, name: &str) -> Result<&'view DomainRow, Stop> {
    view.domains
        .iter()
        .find(|row| row.domain.is_named(name))
        .ok_or_else(|| {
            Refusal::not_found("No domain by that name in this Environment")
                .with_valid(view.domains.iter().map(|row| row.domain.shown()))
                .into()
        })
}

/// Read every domain, refusing when the Environment moved past `expect`.
fn domains(
    cx: &mut Cx<'_>,
    environment: ployz_store::EnvironmentRef,
    expect: Option<u64>,
) -> Result<DomainsView, Stop> {
    let view = cx.one(&DomainsQuery {
        environment,
        service: None,
    })?;
    cx.fresh(&view.environment, expect)?;
    Ok(view)
}

tool_input! {
    pub(crate) struct DomainSet {
        /// The domain to change, by its hostname or a generated domain's prefix, e.g. `app.example.com`. Leave out to add a domain to service.
        #[serde(default)]
        #[schemars(length(min = 1))]
        domain: Option<String>,
        /// The Service to give a new domain, e.g. `web`. Leave out when changing a domain.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        /// Subdomain for a generated domain, e.g. `api`; on a changed one it must be unique in the Organization. Adding with no prefix and no hostname keeps the Service's generated domain or gives it one named after it.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        prefix: Option<DomainPrefix>,
        /// A hostname the member owns, for a new domain, e.g. `app.example.com`. Give this or prefix, not both.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(HOSTNAME), length(max = 253))]
        hostname: Option<Hostname>,
        /// Container port the domain reaches, e.g. `8080`. A new domain defaults to the container's PORT; a changed one keeps its port.
        #[serde(default)]
        #[schemars(range(min = 1, max = 65535))]
        port: Option<u16>,
        /// When changing a domain, go back to the container's PORT. Not with port.
        #[serde(default)]
        default_port: bool,
        /// Require a Ployz login; `{}` gates every path. Replaces the domain's login.
        #[serde(default)]
        login: Option<LoginInput>,
        /// When changing a domain, drop its login.
        #[serde(default)]
        no_login: bool,
        @revision,
        @place(named),
    }
}

impl Tool for DomainSet {
    const NAME: &'static str = "domain_set";
    const TITLE: &'static str = "Add or change a public domain";
    const DESCRIPTION: &'static str = "Give a Service a public domain (a hostname the member owns, or on Ployz Cloud a generated one under the Cluster Domain), or change the port a domain reaches, a generated domain's prefix (which changes its hostname), or its Ployz login. Staged until the next deploy. A custom hostname also needs DNS records, which the result lists. After the deploy, `domain_check` shows whether it is ready.";
    const EFFECT: Effect = Effect::Change { idempotent: true };

    fn example() -> Value {
        json!({ "service": "web", "hostname": "app.example.com" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        match (self.domain, self.service) {
            (Some(_), Some(_)) => Err(Refusal::invalid(
                "Name the domain to change, or the service to add one to, not both",
                "service",
            )
            .into()),
            (None, None) => Err(Refusal::invalid(
                "Name the service to add a domain to, or the domain to change",
                "service",
            )
            .into()),
            (Some(domain), None) => {
                if self.hostname.is_some() {
                    return Err(Refusal::invalid(
                        "A domain's hostname can't change: remove it and add the new one",
                        "hostname",
                    )
                    .into());
                }
                let login = match (self.login, self.no_login) {
                    (Some(_), true) => {
                        return Err(
                            Refusal::invalid("Give login or no_login, not both", "login").into(),
                        );
                    }
                    (Some(login), false) => Some(Some(login.into())),
                    (None, true) => Some(None),
                    (None, false) => None,
                };
                DomainUpdate {
                    domain,
                    prefix: self.prefix,
                    port: self.port,
                    default_port: self.default_port,
                    login,
                    expect_revision: self.expect_revision,
                    project: self.project,
                    environment: self.environment,
                }
                .plan(cx)
            }
            (None, Some(_)) if self.default_port => Err(Refusal::invalid(
                "A new domain already reaches the container's PORT; leave out default_port",
                "default_port",
            )
            .into()),
            (None, Some(_)) if self.no_login => Err(Refusal::invalid(
                "A new domain has no Ployz login unless you give one; leave out no_login",
                "no_login",
            )
            .into()),
            (None, Some(service)) => DomainAdd {
                service,
                prefix: self.prefix,
                hostname: self.hostname,
                port: self.port,
                login: self.login.map(Into::into),
                expect_revision: self.expect_revision,
                project: self.project,
                environment: self.environment,
            }
            .plan(cx),
        }
    }
}

struct DomainAdd {
    service: ServiceName,
    prefix: Option<DomainPrefix>,
    hostname: Option<Hostname>,
    port: Option<u16>,
    login: Option<ServiceRouteLogin>,
    expect_revision: Option<u64>,
    project: Option<ployz_store::ProjectName>,
    environment: Option<ployz_store::EnvironmentName>,
}

impl HasPlace for DomainAdd {
    fn project(&self) -> Option<&ployz_store::ProjectName> {
        self.project.as_ref()
    }
    fn environment(&self) -> Option<&ployz_store::EnvironmentName> {
        self.environment.as_ref()
    }
}

impl DomainAdd {
    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if self.prefix.is_some() && self.hostname.is_some() {
            return Err(Refusal::invalid("Give prefix or hostname, not both", "prefix").into());
        }
        let scope = cx.scope(&self);
        cx.expect(&scope, self.expect_revision)?;
        // Only Cloud reserves the Cluster Domain a generated domain lives under, so on a
        // local Store one could never deploy. A missing Service is refused as missing first.
        if self.hostname.is_none() && cx.is_local() {
            cx.one(&DomainsQuery {
                environment: scope,
                service: Some(self.service.clone()),
            })?;
            let service = self.service;
            return Err(Refusal {
                field: Some("hostname".to_owned()),
                example: Some(DomainSet::example()),
                ..Refusal::new(
                    RpcErrorCode::Unsupported,
                    format!(
                        "Generated domains need Ployz Cloud, which reserves the Cluster Domain \
                         they live under: give {service} a hostname you own instead"
                    ),
                )
            }
            .into());
        }
        let added = cx.write(&AddDomain {
            environment: scope.clone(),
            service: self.service.clone(),
            hostname: self.hostname,
            prefix: self.prefix,
            port: self.port,
            login: self.login.map(Some),
        })?;
        let view = cx.one(&DomainsQuery {
            environment: scope,
            service: Some(self.service),
        })?;
        let written = &added.written.domain;
        let dns = view
            .domains
            .iter()
            .find(|row| row.domain.name == written.name)
            .map(dns)
            .unwrap_or_default();
        Ok(json!({
            "at": added.written.environment.to_string(),
            "added": added.added,
            "domain": domain(written),
            "dns": dns,
            "free_prefix": added.free_prefix,
        }))
    }
}

tool_input! {
    pub(crate) struct DomainCheck {
        /// The domain's hostname, or a generated domain's prefix.
        #[schemars(length(min = 1), example = &"app.example.com")]
        domain: String,
        @place,
    }
}

impl Tool for DomainCheck {
    const NAME: &'static str = "domain_check";
    const TITLE: &'static str = "Check a public domain";
    const DESCRIPTION: &'static str = "Check one public domain right now: its Service, port and status (ready, setting_up or needs_attention). When it is not ready, it says why and lists any DNS records still to create.";
    const EFFECT: Effect = Effect::Read;
    // On Cloud, checking a custom hostname looks up its public DNS now
    // (dashboard/src/modules/config-store/domain-evidence.server.ts, lookUpHostname).
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "domain": "app.example.com" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let environment = cx.scope(&self);
        let view = cx.one(&DomainQuery {
            environment,
            domain: self.domain,
        })?;
        Ok(json!({
            "at": view.environment.to_string(),
            "service": view.domain.domain.service,
            "domain": row(&view.domain),
        }))
    }
}

struct DomainUpdate {
    domain: String,
    prefix: Option<DomainPrefix>,
    port: Option<u16>,
    default_port: bool,
    login: Option<Option<ServiceRouteLogin>>,
    expect_revision: Option<u64>,
    project: Option<ployz_store::ProjectName>,
    environment: Option<ployz_store::EnvironmentName>,
}

impl HasPlace for DomainUpdate {
    fn project(&self) -> Option<&ployz_store::ProjectName> {
        self.project.as_ref()
    }
    fn environment(&self) -> Option<&ployz_store::EnvironmentName> {
        self.environment.as_ref()
    }
}

impl DomainUpdate {
    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let view = domains(cx, scope.clone(), self.expect_revision)?;
        let found = find(&view, &self.domain)?.domain.clone();
        let port = match (self.port, self.default_port) {
            (Some(_), true) => {
                return Err(Refusal::invalid("Give port or default_port, not both", "port").into());
            }
            (Some(port), false) => Some(Some(port)),
            (None, true) => Some(None),
            (None, false) => None,
        };
        if self.prefix.is_none() && port.is_none() && self.login.is_none() {
            return Err(Refusal::invalid(
                "Give prefix, port, default_port, login or no_login",
                "prefix",
            )
            .into());
        }
        let staged = match (self.prefix, &found.name) {
            (Some(_), DomainName::Custom { .. }) => {
                return Err(
                    Refusal::invalid("Only a generated domain has a prefix", "prefix").into(),
                );
            }
            (
                prefix,
                DomainName::Generated {
                    prefix: current, ..
                },
            ) => {
                let prefix = match prefix {
                    Some(prefix) => prefix,
                    None => DomainPrefix::parse(current.clone())
                        .map_err(|_| Refusal::internal("A stored prefix did not parse"))?,
                };
                cx.write(&SetGeneratedDomain {
                    environment: scope,
                    service: found.service.clone(),
                    domain: Some(self.domain),
                    prefix,
                    port,
                    login: self.login,
                })?
            }
            (None, DomainName::Custom { hostname }) => {
                cx.write(&AddDomain {
                    environment: scope,
                    service: found.service.clone(),
                    hostname: Some(hostname.clone()),
                    prefix: None,
                    port: port.unwrap_or(found.port),
                    login: self.login,
                })?
                .written
            }
        };
        Ok(json!({
            "at": staged.environment.to_string(),
            "domain": domain(&staged.domain),
            "staged": true,
        }))
    }
}

tool_input! {
    pub(crate) struct DomainRemove {
        /// The domain's hostname, or a generated domain's prefix.
        #[schemars(length(min = 1), example = &"app.example.com")]
        domain: String,
        @revision,
        @place(named),
    }
}

impl Tool for DomainRemove {
    const NAME: &'static str = "domain_remove";
    const TITLE: &'static str = "Remove a public domain";
    const DESCRIPTION: &'static str = "Take a public domain off its Service. Staged until the next deploy, which asks a human to approve unless the domain was never deployed. The result says whether approval will be asked.";
    // Once removed, the same call finds no domain by that name and is refused.
    const EFFECT: Effect = Effect::Change { idempotent: true };

    fn example() -> Value {
        json!({ "domain": "app.example.com" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let view = domains(cx, scope.clone(), self.expect_revision)?;
        find(&view, &self.domain)?;
        let staged = cx.write(&RemoveDomain {
            environment: scope.clone(),
            domain: self.domain,
        })?;
        // Only a domain waiting for its first Deploy goes without approval.
        let effects = cx.effects_after_write(scope)?;
        let service = format!("{}.", staged.domain.service);
        let asks_approval = effects.iter().any(|effect| {
            effect.kind == DestructiveKind::RemovesDomain
                && effect.path.starts_with(&service)
                && staged.domain.is_named(&effect.name)
        });
        Ok(json!({
            "at": staged.environment.to_string(),
            "removed": staged.domain.shown(),
            "asks_approval": asks_approval,
        }))
    }
}
