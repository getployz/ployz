//! `ployz domain`: the hostnames a Service's ingress answers, each to a container port and
//! perhaps behind a Ployz login. Each change stages the Service's ports, which `ployz
//! deploy` signs, the same edit the dashboard's domains section stages.

use std::net::IpAddr;
use std::num::NonZeroU16;

use clap::{ArgMatches, Command};
use ployz_core::config::ServiceRouteLogin;
use ployz_core::patch::{Base, Patch, ServiceChange};
use ployz_core::{
    EnvValue, Hint, HttpProtocol, IngressHost, IngressLogin, PortPublication, RequestedServiceSpec,
    RpcErrorCode, ServiceName,
};
use serde::Serialize;
use serde_json::json;

use super::authoring::{Authoring, Named};
use super::{Error, leaf_matches, place, runtime};
use crate::cli::{base, choice, positional, repeated, value};
use crate::ui::{self, Answer, Done, Table};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage public domains")
}

pub(super) fn add_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Give a Service a domain you own; staged until you deploy. A hostname behind a Ployz login on any Service keeps it, and a Service behind one gives it that login",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("host", true).help("Hostname, like app.example.com"))
    .arg(port_arg())
    .args(login_args())
}

pub(super) fn set_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Change a domain's port or its Ployz login, which the login flags given replace; staged until you deploy",
    ))
    .arg(positional("domain", true).help("Hostname, like app.example.com"))
    .arg(
        value("port", None)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches"),
    )
    .args(login_args())
}

fn port_arg() -> clap::Arg {
    value("port", None)
        .value_parser(clap::value_parser!(u16).range(1..))
        .help("Container port it reaches [default: the Service's PORT variable, else 80]")
}

fn login_args() -> [clap::Arg; 4] {
    [
        value("login", None)
            .value_name("on|off")
            .num_args(0..=1)
            .default_missing_value("on")
            .value_parser(choice(&[("on", true), ("off", false)]))
            .help("Ask visitors to sign in with Ployz first; off lets everyone in"),
        repeated("login-open")
            .value_name("PATH")
            .conflicts_with("login-only")
            .help("A path anyone reaches without signing in, like /webhook/*; repeat for more"),
        repeated("login-only")
            .value_name("PATH")
            .help("Ask for the login only on this path, like /admin/*; repeat for more"),
        value("login-user-header", None)
            .value_name("HEADER")
            .help("Send who signed in to the app in this header too, like X-WEBAUTH-USER"),
    ]
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "List domains, each with its Service, port and Ployz login",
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

/// What a command asks of a domain's Ployz login.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum LoginAsk {
    /// Nothing said: a domain keeps the login it has, and a new one takes its hostname's
    /// or its Service's.
    Unsaid,
    Off,
    /// This whole login, in place of any the domain had.
    On(IngressLogin),
}

impl LoginAsk {
    /// The login asked for in `ServiceRouteLogin`'s terms, lowered as the Servers read it.
    pub(super) fn on(asked: &ServiceRouteLogin) -> Result<Self, ployz_core::ValueError> {
        asked.lowered().map(Self::On)
    }

    /// A new domain's login: this one, or `inherited` when nothing was said.
    pub(super) fn added(&self, inherited: Option<IngressLogin>) -> Option<IngressLogin> {
        match self {
            Self::Unsaid => inherited,
            Self::Off | Self::On(_) => self.kept(None),
        }
    }

    /// A held domain's login with this asked of it.
    pub(super) fn kept(&self, held: Option<&IngressLogin>) -> Option<IngressLogin> {
        match self {
            Self::Unsaid => held.cloned(),
            Self::Off => None,
            Self::On(login) => Some(login.clone()),
        }
    }
}

fn login_ask(matches: &ArgMatches) -> Result<LoginAsk, Error> {
    let paths = |id: &str| -> Vec<String> {
        (matches.get_many::<String>(id).into_iter().flatten())
            .cloned()
            .collect()
    };
    let asked = ServiceRouteLogin {
        open: paths("login-open"),
        only: paths("login-only"),
        user_header: matches.get_one::<String>("login-user-header").cloned(),
    };
    let detailed = asked != ServiceRouteLogin::default();
    match matches.get_one::<bool>("login").copied() {
        Some(false) if detailed => Err(Error::usage(
            "--login off lets everyone in, so it takes no --login-open, --login-only or --login-user-header.",
        )),
        Some(false) => Ok(LoginAsk::Off),
        None if !detailed => Ok(LoginAsk::Unsaid),
        Some(true) | None => LoginAsk::on(&asked).map_err(|error| {
            Error::caused(
                RpcErrorCode::InvalidArgument,
                "That isn't a login Ployz can ask for.",
                error,
            )
        }),
    }
}

/// The login a new domain takes when none is asked: its hostname's own, else from the
/// Service's other domains.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Inherited {
    /// The hostname is gated on `on`, deployed or staged, so it keeps that login when it
    /// moves there or comes back.
    Own {
        login: IngressLogin,
        on: ServiceName,
    },
    /// Every gated domain asks for this login; `from` is one of them.
    Shared {
        login: IngressLogin,
        from: IngressHost,
    },
    /// Its gated domains ask for different logins, so the new one asks on every path.
    Differing,
}

impl Inherited {
    pub(super) fn login(&self) -> IngressLogin {
        match self {
            Self::Own { login, .. } | Self::Shared { login, .. } => login.clone(),
            Self::Differing => every_path(),
        }
    }
}

fn every_path() -> IngressLogin {
    IngressLogin::new(Vec::new(), Vec::new(), None).expect("no paths is every path")
}

/// The login `ports`' gated domains share, staged ones first, or [`Inherited::Differing`].
/// `None` when no domain is gated, so a new domain is public.
pub(super) fn inherited(ports: &[PortPublication]) -> Option<Inherited> {
    let mut gated = ports.iter().filter_map(|port| match port {
        PortPublication::Ingress {
            hostname,
            login: Some(login),
            ..
        } => Some((hostname, login)),
        PortPublication::Ingress { .. } | PortPublication::Host { .. } => None,
    });
    let (from, login) = gated.next()?;
    Some(match gated.all(|(_, other)| other == login) {
        true => Inherited::Shared {
            login: login.clone(),
            from: from.clone(),
        },
        false => Inherited::Differing,
    })
}

/// The login `host` asks for on any Service, staged or deployed: moving a gated hostname
/// to another Service before deploying doesn't leave it public.
pub(super) fn own(held: &[Held], host: &IngressHost) -> Option<Inherited> {
    held.iter().find_map(|service| {
        (service.staged.iter().chain(&service.running)).find_map(|(had, _, login)| match login {
            Some(login) if had == host => Some(Inherited::Own {
                login: login.clone(),
                on: service.name.clone(),
            }),
            Some(_) | None => None,
        })
    })
}

/// What `named` publishes on every copy, with what's staged landed and as it runs now:
/// removing a gated domain before adding another doesn't leave the new one public.
fn every_copy(named: &Named, patch: &Patch) -> Vec<PortPublication> {
    match named {
        Named::Running { id, specs, .. } => (specs.iter())
            .flat_map(|spec| super::setting::with_staged(spec, patch, *id).ports)
            .chain(specs.iter().flat_map(|spec| spec.ports.clone()))
            .collect(),
        Named::Draft(spec) => spec.ports.clone(),
    }
}

/// One domain as `ls` shows it.
#[derive(Serialize)]
struct Row {
    service: String,
    domain: IngressHost,
    port: NonZeroU16,
    /// Whether it asks visitors for a Ployz login.
    login: bool,
    /// The paths and header that login covers, `None` without one.
    login_rule: Option<IngressLogin>,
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
pub(super) fn new_domain(
    hostname: IngressHost,
    container_port: NonZeroU16,
    login: Option<IngressLogin>,
) -> PortPublication {
    PortPublication::Ingress {
        hostname,
        load_balancer_port: NonZeroU16::new(443).expect("443 is nonzero"),
        container_port,
        http_protocol: HttpProtocol::Https,
        login,
    }
}

type Domain = (IngressHost, NonZeroU16, Option<IngressLogin>);

/// `ports`' domains, each once.
fn domains<'a>(ports: impl IntoIterator<Item = &'a PortPublication>) -> Vec<Domain> {
    let mut domains = Vec::new();
    for port in ports {
        if let PortPublication::Ingress {
            hostname,
            container_port,
            login,
            ..
        } = port
        {
            let domain = (hostname.clone(), *container_port, login.clone());
            if !domains.contains(&domain) {
                domains.push(domain);
            }
        }
    }
    domains
}

/// A Service's domains across every copy it runs: mid-deploy, a domain only one copy has
/// is still found.
pub(super) struct Held {
    name: ServiceName,
    removing: bool,
    /// What the copies publish once what's staged lands.
    staged: Vec<Domain>,
    /// What the copies publish now; none for a draft.
    running: Vec<Domain>,
}

pub(super) fn held(base: &Base, patch: &Patch) -> Vec<Held> {
    let mut held: Vec<Held> = base
        .services()
        .map(|(id, name, specs)| {
            let specs: Vec<_> = (specs.iter())
                .map(ployz_core::ResolvedServiceSpec::to_requested)
                .collect();
            let running = domains(specs.iter().flat_map(|spec| &spec.ports));
            let removing = matches!(
                patch.services().get(&id),
                Some(ServiceChange::Remove { .. })
            );
            let staged = (specs.iter())
                .map(|spec| super::setting::with_staged(spec, patch, id).ports)
                .collect::<Vec<_>>();
            Held {
                name: name.clone(),
                removing,
                staged: domains(staged.iter().flatten()),
                running,
            }
        })
        .collect();
    held.extend(patch.new_services().iter().map(|draft| Held {
        name: draft.name.clone(),
        removing: false,
        staged: domains(&draft.ports),
        running: Vec::new(),
    }));
    held
}

/// The Service whose domains, as staged, hold `host`.
fn holder<'a>(held: &'a [Held], host: &IngressHost) -> Option<&'a Held> {
    held.iter()
        .find(|service| service.staged.iter().any(|(had, ..)| had == host))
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

fn port(matches: &ArgMatches) -> Option<NonZeroU16> {
    matches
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

/// One change to a Service's domains.
#[derive(Debug)]
enum Change {
    Add {
        service: String,
        host: IngressHost,
        port: Option<NonZeroU16>,
        login: LoginAsk,
    },
    /// Every publication of `host` takes `port`, when given, and `login` asked of it.
    Set {
        host: IngressHost,
        port: Option<NonZeroU16>,
        login: LoginAsk,
    },
    /// Every publication of `host` goes.
    Remove { host: IngressHost },
}

impl Change {
    /// What `ployz domain add` asks.
    fn add(root: &ArgMatches) -> Result<Self, Error> {
        let matches = leaf_matches(root);
        Ok(Self::Add {
            service: (matches.get_one::<String>("service").cloned()).unwrap_or_default(),
            host: host(root, "host")?,
            port: port(matches),
            login: login_ask(matches)?,
        })
    }

    /// What `ployz domain set` asks: a port, a login, or both.
    fn set(root: &ArgMatches) -> Result<Self, Error> {
        let matches = leaf_matches(root);
        let host = host(root, "domain")?;
        let (port, login) = (port(matches), login_ask(matches)?);
        if port.is_none() && login == LoginAsk::Unsaid {
            return Err(Error::usage(format!(
                "Say what changes on {host}: --port, or its Ployz login with --login."
            )));
        }
        Ok(Self::Set { host, port, login })
    }

    fn remove(root: &ArgMatches) -> Result<Self, Error> {
        Ok(Self::Remove {
            host: host(root, "domain")?,
        })
    }
}

/// What a [`Change`] staged.
struct Staged {
    service: ServiceName,
    /// The added domain's port and login.
    added: Option<(NonZeroU16, Option<IngressLogin>)>,
    /// Where an added domain's login came from when none was asked.
    taken: Option<Inherited>,
}

/// The Service `typed` names, given what's staged: `Authoring::named`.
type Naming<'a> = &'a dyn Fn(&Patch, &str) -> Result<Named, Error>;

/// Stage `change` in `patch`, on what `base` runs with what `patch` already stages.
fn stage(
    base: &Base,
    patch: &mut Patch,
    change: &Change,
    named: Naming<'_>,
    namespace: &dyn std::fmt::Display,
) -> Result<Staged, Error> {
    let services = held(base, patch);
    let (host, typed) = match change {
        Change::Add { service, host, .. } => {
            if let Some(holder) = holder(&services, host) {
                return Err(Error::conflict(format!(
                    "{} already has the domain {host}.",
                    holder.name
                ))
                .hint(match holder.name.as_str() == service {
                    true => Hint::Next(format!("ployz domain set {host}")),
                    false => Hint::Inspect("ployz domain ls".into()),
                }));
            }
            (host, service.clone())
        }
        Change::Set { host, .. } | Change::Remove { host } => {
            let holder = holder(&services, host).ok_or_else(|| {
                Error::not_found(format!("No Service in {namespace} has the domain {host}."))
                    .hint(Hint::Inspect("ployz domain ls".into()))
            })?;
            (host, holder.name.to_string())
        }
    };
    let named = named(patch, &typed)?;
    let service = match &named {
        Named::Running { name, .. } => name.clone(),
        Named::Draft(spec) => spec.name.clone(),
    };
    let taken = match change {
        Change::Add {
            login: LoginAsk::Unsaid,
            ..
        } => own(&services, host).or_else(|| inherited(&every_copy(&named, patch))),
        Change::Add { .. } | Change::Set { .. } | Change::Remove { .. } => None,
    };
    let mut added = None;
    Authoring::reshape(patch, named, "ports", |spec| {
        match change {
            Change::Add { port, login, .. } => {
                let port = port.unwrap_or_else(|| default_port(spec));
                let login = login.added(taken.as_ref().map(Inherited::login));
                spec.ports
                    .push(new_domain(host.clone(), port, login.clone()));
                added = Some((port, login));
            }
            Change::Set { port, login, .. } => {
                for publication in &mut spec.ports {
                    if let PortPublication::Ingress {
                        hostname,
                        container_port,
                        login: held,
                        ..
                    } = publication
                        && hostname == host
                    {
                        if let Some(port) = port {
                            *container_port = *port;
                        }
                        *held = login.kept(held.as_ref());
                    }
                }
            }
            Change::Remove { .. } => spec.ports.retain(|publication| {
                !matches!(publication, PortPublication::Ingress { hostname, .. } if hostname == host)
            }),
        }
        Ok(())
    })?;
    Ok(Staged {
        service,
        added,
        taken,
    })
}

/// Stage `change` in the Environment `root` names.
fn staged(root: &ArgMatches, change: &Change) -> Result<(Authoring, Staged), Error> {
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let mut staged = None;
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                let named = |patch: &Patch, typed: &str| authoring.named(&base, patch, typed);
                staged = Some(stage(&base, patch, change, &named, &authoring.namespace)?);
                Ok::<_, Error>(())
            })
            .await?;
        Ok((authoring, staged.expect("the change was staged")))
    })
}

pub(super) fn add(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let change = Change::add(root)?;
    let (authoring, staged) = staged(root, &change)?;
    let Change::Add { host, .. } = &change else {
        unreachable!("an add")
    };
    let service = &staged.service;
    let (port, login) = staged.added.expect("an add adds");
    let reaching = format!("{host} for {service}, reaching port {port}");
    let what = match (&staged.taken, &login) {
        (Some(Inherited::Own { on, .. }), _) => {
            format!("{reaching} behind the Ployz login it had on {on}")
        }
        (Some(Inherited::Shared { from, .. }), _) => {
            format!("{reaching} behind the Ployz login it took from {from}")
        }
        (Some(Inherited::Differing), _) => format!(
            "{reaching} behind a Ployz login on every path, since {service}'s domains ask for different ones"
        ),
        (None, Some(login)) => format!("{reaching}, which {}", login.shown()),
        (None, None) => reaching,
    };
    let (login_from, login_from_service) = match &staged.taken {
        Some(Inherited::Own { on, .. }) => (Some(host), Some(on)),
        Some(Inherited::Shared { from, .. }) => (Some(from), None),
        Some(Inherited::Differing) | None => (None, None),
    };
    Ok(out.done(
        &json!({
            "namespace": authoring.namespace,
            "service": service,
            "domain": host,
            "port": port,
            "login": login,
            "login_from": login_from,
            "login_from_service": login_from_service,
            "logins_differed": staged.taken == Some(Inherited::Differing),
            "proposed": authoring.staging.proposes(),
        }),
        authoring.said_staged(&what),
    )?)
}

pub(super) fn set(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let change = Change::set(root)?;
    let (authoring, staged) = staged(root, &change)?;
    let Change::Set { host, port, login } = &change else {
        unreachable!("a set")
    };
    let mut said = Vec::new();
    if let Some(port) = port {
        said.push(format!("reaching port {port}"));
    }
    match login {
        LoginAsk::Unsaid => {}
        LoginAsk::Off => said.push("open to everyone".to_owned()),
        LoginAsk::On(login) => said.push(login.shown()),
    }
    let login = match login {
        LoginAsk::Unsaid => None,
        LoginAsk::Off => Some(json!(false)),
        LoginAsk::On(login) => Some(json!(login)),
    };
    Ok(out.done(
        &json!({
            "namespace": authoring.namespace,
            "service": staged.service,
            "domain": host,
            "port": port,
            "login": login,
            "proposed": authoring.staging.proposes(),
        }),
        authoring.said_staged(&format!("{host} {}", said.join(", "))),
    )?)
}

pub(super) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let change = Change::remove(root)?;
    let (authoring, staged) = staged(root, &change)?;
    let Change::Remove { host } = &change else {
        unreachable!("a remove")
    };
    let service = &staged.service;
    Ok(out.done(
        &json!({ "namespace": authoring.namespace, "service": service, "domain": host, "proposed": authoring.staging.proposes() }),
        authoring.said_staged(&format!("removing {host} from {service}")),
    )?)
}

/// `services`' domains as `ls` shows them, only `only`'s when given.
fn rows(services: &[Held], only: Option<&str>) -> Vec<Row> {
    let mut rows = Vec::new();
    for service in services {
        if only.is_some_and(|only| service.name.as_str() != only) {
            continue;
        }
        let now: &[Domain] = match service.removing {
            true => &[],
            false => &service.staged,
        };
        let row = |(domain, port, login): &Domain, staged| Row {
            service: service.name.to_string(),
            domain: domain.clone(),
            port: *port,
            login: login.is_some(),
            login_rule: login.clone(),
            staged,
        };
        for domain in now {
            let staged = match service.running.iter().any(|(had, ..)| *had == domain.0) {
                false => Some(RowStaged::New),
                true if !service.running.contains(domain) => Some(RowStaged::Changed),
                true => None,
            };
            rows.push(row(domain, staged));
        }
        for domain in &service.running {
            if !now.iter().any(|(held, ..)| *held == domain.0) {
                rows.push(row(domain, Some(RowStaged::Removing)));
            }
        }
    }
    rows
}

pub(super) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let only = leaf_matches(root).get_one::<String>("service").cloned();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let base = authoring.base();
        let patch = authoring.staged().await?;
        let services = held(&base, &patch);
        if let Some(only) = &only
            && !services.iter().any(|service| service.name.as_str() == only)
        {
            return Err(Error::not_found(format!(
                "No Service {only} runs or is staged in {}.",
                authoring.namespace
            ))
            .hint(Hint::Inspect("ployz get".into())));
        }
        let rows = rows(&services, only.as_deref());
        let mut table = Table::new(
            ["SERVICE", "DOMAIN", "PORT", "LOGIN", "STAGED"],
            format!("No Service in {} has a domain yet.", authoring.namespace),
        );
        for row in &rows {
            table.row([
                row.service.clone(),
                row.domain.to_string(),
                row.port.to_string(),
                row.login_rule
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), IngressLogin::shown),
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
        let probed = new_domain(
            host.clone(),
            NonZeroU16::new(80).expect("80 is nonzero"),
            None,
        );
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

#[cfg(test)]
#[path = "domain_tests.rs"]
mod tests;
