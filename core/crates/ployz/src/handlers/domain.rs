//! `ployz domain`: the hostnames a Service's ingress answers, each to a container port.
//! Each change stages the Service's ports, which `ployz deploy` signs, the same edit the
//! dashboard's domains section stages.

use std::net::IpAddr;
use std::num::NonZeroU16;

use clap::{ArgMatches, Command};
use ployz_core::{
    EnvValue, Hint, HttpProtocol, IngressHost, PortPublication, RequestedServiceSpec,
};
use serde::Serialize;
use serde_json::json;

use super::authoring::Authoring;
use super::config::{Current, Staged, current};
use super::{Error, leaf_matches, place, runtime};
use crate::cli::{base, positional, value};
use crate::ui::{self, Answer, Done, Table};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage public domains")
}

pub(super) fn add_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Give a Service a domain you own; staged until you deploy",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("host", true).help("Hostname, like app.example.com"))
    .arg(port_arg())
}

pub(super) fn set_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Change the container port a domain reaches; staged until you deploy",
    ))
    .arg(positional("domain", true).help("Hostname, like app.example.com"))
    .arg(
        value("port", None)
            .required(true)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches"),
    )
}

fn port_arg() -> clap::Arg {
    value("port", None)
        .value_parser(clap::value_parser!(u16).range(1..))
        .help("Container port it reaches [default: the Service's PORT variable, else 80]")
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "List domains, each with its Service and port",
    ))
    .arg(positional("service", false).help("Only this Service's domains"))
}

pub(super) fn remove_command(command: Command) -> Command {
    place::scoped(base(command, "Remove a domain; it serves until you deploy"))
        .arg(positional("domain", true).help("Hostname, like app.example.com"))
}

pub(super) fn check_command(command: Command) -> Command {
    base(command, "Check that a domain's DNS reaches your Servers")
        .arg(positional("domain", true).help("Hostname, like app.example.com"))
}

/// One domain as `ls` shows it.
#[derive(Serialize)]
struct Row {
    service: String,
    domain: IngressHost,
    port: NonZeroU16,
    /// Whether it asks visitors for a Ployz login, which the CLI doesn't change.
    login: bool,
    /// What the next Deploy does to it, `None` when nothing.
    staged: Option<RowStaged>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum RowStaged {
    New,
    Changed,
    Removing,
}

/// A domain a person adds, reaching `container_port`: served over https, so its Servers get
/// it a certificate, as every release before the Config Store's removal lowered one.
pub(super) fn new_domain(hostname: IngressHost, container_port: NonZeroU16) -> PortPublication {
    PortPublication::Ingress {
        hostname,
        load_balancer_port: NonZeroU16::new(443).expect("443 is nonzero"),
        container_port,
        http_protocol: HttpProtocol::Https,
        login: None,
    }
}

/// A Service's domains: each hostname with its port and whether it has a login.
fn domains(spec: &RequestedServiceSpec) -> Vec<(IngressHost, NonZeroU16, bool)> {
    spec.ports
        .iter()
        .filter_map(|port| match port {
            PortPublication::Ingress {
                hostname,
                container_port,
                login,
                ..
            } => Some((hostname.clone(), *container_port, login.is_some())),
            PortPublication::Host { .. } => None,
        })
        .collect()
}

/// The Service in `services` whose domains hold `host`.
fn holder<'a>(services: &'a [Current], host: &IngressHost) -> Option<&'a Current> {
    services
        .iter()
        .find(|service| domains(&service.spec).iter().any(|(held, ..)| held == host))
}

fn host(root: &ArgMatches, id: &str) -> Result<IngressHost, Error> {
    let typed = leaf_matches(root)
        .get_one::<String>(id)
        .map(|typed| typed.trim().to_ascii_lowercase())
        .unwrap_or_default();
    IngressHost::parse(&typed).map_err(|_| {
        Error::usage(format!(
            "{typed} isn't a hostname: use lowercase letters, digits and hyphens, with a dot between labels, and no scheme, port or path."
        ))
    })
}

fn port(root: &ArgMatches) -> Option<NonZeroU16> {
    leaf_matches(root)
        .get_one::<u16>("port")
        .copied()
        .and_then(NonZeroU16::new)
}

/// The port a new domain reaches when none is given: the Service's `PORT`, else 80.
fn default_port(spec: &RequestedServiceSpec) -> NonZeroU16 {
    spec.container
        .environment
        .get("PORT")
        .and_then(EnvValue::text)
        .and_then(|text| text.parse().ok())
        .unwrap_or(NonZeroU16::new(80).expect("80 is nonzero"))
}

fn not_found(host: &IngressHost, authoring: &Authoring) -> Error {
    Error::not_found(format!(
        "No Service in {} has the domain {host}.",
        authoring.namespace
    ))
    .hint(Hint::Inspect("ployz domain ls".into()))
}

pub(super) fn add(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let host = host(root, "host")?;
    let typed = leaf_matches(root)
        .get_one::<String>("service")
        .cloned()
        .unwrap_or_default();
    let port = port(root);
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let mut reached = None;
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                let services = current(&base, patch);
                if let Some(held) = holder(&services, &host) {
                    return Err(Error::conflict(format!(
                        "{} already has the domain {host}.",
                        held.name
                    ))
                    .hint(Hint::Inspect("ployz domain ls".into())));
                }
                let named = authoring.named(&base, patch, &typed)?;
                Authoring::reshape(patch, named, "ports", |spec| {
                    let container_port = port.unwrap_or_else(|| default_port(spec));
                    reached = Some(container_port);
                    spec.ports.push(new_domain(host.clone(), container_port));
                    Ok(())
                })
            })
            .await?;
        let port = reached.expect("the edit ran");
        Ok(out.done(
            &json!({ "namespace": authoring.namespace, "service": typed, "domain": host, "port": port, "proposed": authoring.staging.proposes() }),
            authoring.said_staged(&format!("{host} for {typed}, reaching port {port}")),
        )?)
    })
}

pub(super) fn set(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let host = host(root, "domain")?;
    let port = port(root).expect("clap requires --port");
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let mut service = String::new();
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                let services = current(&base, patch);
                let held = holder(&services, &host).ok_or_else(|| not_found(&host, &authoring))?;
                service = held.name.to_string();
                let named = authoring.named(&base, patch, &service)?;
                Authoring::reshape(patch, named, "ports", |spec| {
                    for publication in &mut spec.ports {
                        if let PortPublication::Ingress {
                            hostname,
                            container_port,
                            login,
                            ..
                        } = publication
                            && *hostname == host
                        {
                            if login.is_some() {
                                return Err(gated(&host));
                            }
                            *container_port = port;
                        }
                    }
                    Ok(())
                })
            })
            .await?;
        Ok(out.done(
            &json!({ "namespace": authoring.namespace, "service": service, "domain": host, "port": port, "proposed": authoring.staging.proposes() }),
            authoring.said_staged(&format!("{host} reaching port {port}")),
        )?)
    })
}

/// The refusal for changing a domain behind a Ployz login, which this release can't edit.
fn gated(host: &IngressHost) -> Error {
    Error::coded(
        ployz_core::RpcErrorCode::Unsupported,
        format!(
            "{host} asks visitors for a Ployz login, which this release can't change; nothing was staged."
        ),
    )
}

pub(super) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let host = host(root, "domain")?;
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let mut service = String::new();
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                let services = current(&base, patch);
                let held = holder(&services, &host).ok_or_else(|| not_found(&host, &authoring))?;
                service = held.name.to_string();
                let named = authoring.named(&base, patch, &service)?;
                Authoring::reshape(patch, named, "ports", |spec| {
                    spec.ports.retain(|publication| {
                        !matches!(publication, PortPublication::Ingress { hostname, .. } if *hostname == host)
                    });
                    Ok(())
                })
            })
            .await?;
        Ok(out.done(
            &json!({ "namespace": authoring.namespace, "service": service, "domain": host, "proposed": authoring.staging.proposes() }),
            authoring.said_staged(&format!("removing {host} from {service}")),
        )?)
    })
}

pub(super) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let only = leaf_matches(root).get_one::<String>("service").cloned();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let patch = authoring.staged().await?;
        let services = current(&base, &patch);
        if let Some(only) = &only
            && !services.iter().any(|service| service.name.as_str() == only)
        {
            return Err(Error::not_found(format!(
                "No Service {only} runs or is staged in {}.",
                authoring.namespace
            ))
            .hint(Hint::Inspect("ployz get".into())));
        }
        let mut rows = Vec::new();
        for service in &services {
            if only
                .as_deref()
                .is_some_and(|only| service.name.as_str() != only)
            {
                continue;
            }
            let running = service.service_id.and_then(|id| {
                base.services()
                    .find(|(found, ..)| *found == id)
                    .and_then(|(.., specs)| specs.first().map(|spec| domains(&spec.to_requested())))
            });
            let now = match service.staged {
                Some(Staged::Remove) => Vec::new(),
                _ => domains(&service.spec),
            };
            for (domain, port, login) in &now {
                let was = running.iter().flatten().find(|(held, ..)| held == domain);
                rows.push(Row {
                    service: service.name.to_string(),
                    domain: domain.clone(),
                    port: *port,
                    login: *login,
                    staged: match was {
                        None => Some(RowStaged::New),
                        Some((_, was, _)) if was != port => Some(RowStaged::Changed),
                        Some(_) => None,
                    },
                });
            }
            for (domain, port, login) in running.iter().flatten() {
                if !now.iter().any(|(held, ..)| held == domain) {
                    rows.push(Row {
                        service: service.name.to_string(),
                        domain: domain.clone(),
                        port: *port,
                        login: *login,
                        staged: Some(RowStaged::Removing),
                    });
                }
            }
        }
        let mut table = Table::new(
            ["SERVICE", "DOMAIN", "PORT", "STAGED"],
            format!("No Service in {} has a domain yet.", authoring.namespace),
        );
        for row in &rows {
            table.row([
                row.service.clone(),
                row.domain.to_string(),
                row.port.to_string(),
                match row.staged {
                    None => "",
                    Some(RowStaged::New) => "new",
                    Some(RowStaged::Changed) => "changed",
                    Some(RowStaged::Removing) => "removing",
                }
                .to_owned(),
            ]);
        }
        Ok(out.fanout("domains", &rows, &authoring.gaps(), || ui::rows(&table))?)
    })
}

pub(super) fn check(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let host = host(root, "domain")?;
    let leaf = leaf_matches(root);
    let context = leaf.get_one::<String>("context").map(String::as_str);
    runtime()?.block_on(async {
        let mut client = super::route::connect_full(leaf, context).await?;
        let live = ployz_client::patch::read_live(&mut client).await?;
        let machines = &live.machines;
        let ids: Vec<_> = machines.iter().map(|machine| machine.machine.id).collect();
        let mut addresses: Vec<IpAddr> = machines
            .iter()
            .filter_map(|machine| machine.machine.public_ip)
            .collect();
        addresses.sort();
        addresses.dedup();
        // The check below reads an unbuilt probe as no problem, so build one first.
        ployz_core::HostnameProbe::new(std::time::Duration::from_secs(2)).map_err(|error| {
            Error::caused(
                ployz_core::RpcErrorCode::Internal,
                format!("{host} couldn't be checked from this computer."),
                error,
            )
        })?;
        let probed = new_domain(host.clone(), NonZeroU16::new(80).expect("80 is nonzero"));
        let problems: Vec<String> = ployz_client::dns::resolve_ingress_dns_warnings_for_ports(
            [&probed],
            &ids,
            &addresses,
            &[],
            None,
        )
        .await
        .iter()
        .map(ToString::to_string)
        .collect();
        let reaches = problems.is_empty();
        Ok(out.fanout(
            "check",
            &json!({ "domain": host, "reaches": reaches, "problems": problems }),
            &ui::Gaps::from_parts(live.failures.clone(), live.omitted.clone()).observed(machines),
            || {
                if reaches {
                    ui::stream(format!("{host} reaches your Servers."));
                } else {
                    for problem in &problems {
                        ui::warn(problem.clone());
                    }
                    ui::stream(format!("{host} doesn't reach your Servers yet."));
                }
            },
        )?)
    })
}
