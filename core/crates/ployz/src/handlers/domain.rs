//! `ployz domain`: a Service's public domains in the Config Store. A generated one
//! lives under the Organization's Cluster Domain; a custom one is any hostname you own.
//! Both are staged until a Deploy, and each reads Ready, Setting up or Needs attention
//! with at most one action.

use crate::ui::Next;
use clap::{ArgMatches, Command};
use ployz_core::config::ServiceRouteLogin;
use ployz_core::{DomainPrefix, Hint, RpcErrorCode};
use ployz_store::{
    AddDomain, DomainAction, DomainName, DomainQuery, DomainRow, DomainStaged, DomainStatus,
    DomainsQuery, Hostname, LoginShown, RemoveDomain, SetGeneratedDomain,
};

use super::shared::staged::{StagedReport, Then};
use super::store;
use super::{Error, leaf_matches, required};
use crate::cli::{positional, repeated, value};
use crate::ui::{self, Cell, Fields, Table, Tone};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage public domains")
}

pub(super) fn add_command(command: Command) -> Command {
    store::scoped(
        command.about("Give a Service a domain: HOST for a custom one, none for a generated one"),
    )
    .arg(positional("service", true).help("Service name"))
    .arg(positional("host", false).help("Custom hostname, like app.example.com"))
    .arg(value("prefix", None).conflicts_with("host").help(
        "Generated domain's prefix [default: a free one when the Service has no generated domain]",
    ))
    .arg(
        value("port", None)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches [default: the container's PORT]"),
    )
    .args(login_args())
}

pub(super) fn set_command(command: Command) -> Command {
    store::scoped(command.about(
        "Change a Service's domain: a generated one's prefix, its port or its Ployz login; staged until you deploy",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("prefix", true).help(
        "The domain to change, or a new prefix for its generated domain: one DNS label, unique among the Organization's generated domains",
    ))
    .arg(
        value("domain", None)
            .help("Which generated domain, by hostname or prefix, when it has several"),
    )
    .arg(
        value("port", None)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches [default: the container's PORT]"),
    )
    .args(login_args())
    .arg(
        value("patch", None)
            .value_name("JSON")
            .conflicts_with_all(["login", "login-open", "login-only", "login-user-header"])
            .help("Set the domain's login from an object shaped like its --json, for example '{\"login\":{\"open\":[\"/webhook/*\"]}}'; null removes it"),
    )
}

fn login_args() -> [clap::Arg; 4] {
    [
        value("login", None)
            .num_args(0..=1)
            .require_equals(true)
            .default_missing_value("on")
            .value_parser(["on", "off"])
            .help("Ask visitors to sign in with Ployz first; =off lets everyone in again"),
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

pub(super) enum LoginEdit {
    Keep,
    Remove,
    Set(ServiceRouteLogin),
}

impl LoginEdit {
    pub(super) fn field(self) -> Option<Option<ServiceRouteLogin>> {
        match self {
            Self::Keep => None,
            Self::Remove => Some(None),
            Self::Set(login) => Some(Some(login)),
        }
    }
}

pub(super) fn login_arg(matches: &ArgMatches) -> Result<LoginEdit, Error> {
    if let Some(patch) = matches.try_get_one::<String>("patch").ok().flatten() {
        let mut patch: serde_json::Map<String, serde_json::Value> = serde_json::from_str(patch)
            .map_err(|_| {
                Error::usage("--patch expects a JSON object, for example '{\"login\":{}}'")
            })?;
        let login = patch.remove("login");
        if !patch.is_empty() {
            return Err(Error::usage(
                "--patch takes only login; use --port for the port",
            ));
        }
        let Some(login) = login else {
            return Ok(LoginEdit::Keep);
        };
        let login: Option<ServiceRouteLogin> = serde_json::from_value(login).map_err(|_| {
            Error::usage("A login is null or an object with open or only paths and a userHeader")
        })?;
        return Ok(login.map_or(LoginEdit::Remove, LoginEdit::Set));
    }
    let paths = |name| {
        matches
            .get_many::<String>(name)
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
    };
    let login = ServiceRouteLogin {
        open: paths("login-open"),
        only: paths("login-only"),
        user_header: matches.get_one::<String>("login-user-header").cloned(),
    };
    let options = login != ServiceRouteLogin::default();
    match matches.get_one::<String>("login").map(String::as_str) {
        Some("off") if options => Err(Error::usage(
            "--login=off takes no login options: leave out --login-open, --login-only and --login-user-header",
        )),
        Some("off") => Ok(LoginEdit::Remove),
        Some(_) => Ok(LoginEdit::Set(login)),
        None if options => Ok(LoginEdit::Set(login)),
        None => Ok(LoginEdit::Keep),
    }
}

pub(super) fn list_command(command: Command) -> Command {
    store::scoped(
        command.about("List domains: Ready, Setting up or Needs attention, and what to do"),
    )
    .arg(positional("service", false).help("Only this Service's domains"))
}

pub(super) fn remove_command(command: Command) -> Command {
    store::scoped(command.about("Remove a domain; it serves until a Deploy"))
        .arg(positional("domain", true).help("Hostname, or a generated domain's prefix"))
}

pub(super) fn check_command(command: Command) -> Command {
    store::scoped(command.about("Re-check a domain's DNS and certificate now"))
        .arg(positional("domain", true).help("Hostname, or a generated domain's prefix"))
}

pub(super) fn add(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let hostname = matches
        .get_one::<String>("host")
        .map(|host| {
            let value = host.trim();
            let value = value.strip_suffix('.').unwrap_or(value);
            Hostname::parse(value)
                .or_else(|_| Hostname::parse_custom(host))
                .map_err(Error::from)
        })
        .transpose()?;
    let prefix = matches
        .get_one::<String>("prefix")
        .map(|prefix| prefix_arg(prefix))
        .transpose()?;
    let add = AddDomain {
        environment: store::environment(matches)?,
        service: store::service_name(matches, "service")?,
        hostname,
        prefix,
        port: matches.get_one::<u16>("port").copied().map(Some),
        login: login_arg(matches)?.field(),
        only_add: true,
    };
    let store = store::store(root)?;
    // Only Cloud reserves the Cluster Domain a generated one lives under, so without
    // it one could never deploy: refuse it rather than stage what blocks every Deploy.
    if add.hostname.is_none() && store.local().is_some() {
        // A Service that isn't there is refused as missing, before it's told what to add.
        store.read(&DomainsQuery {
            environment: add.environment.clone(),
            service: Some(add.service.clone()),
        })?;
        let service = add.service.as_str();
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            format!(
                "Generated domains need Ployz Cloud, which reserves the Cluster Domain they \
                 live under: give {service} a hostname you own instead"
            ),
        )
        .hint(Hint::Next(store::next(
            matches,
            &["domain", "add", service, "HOST"],
        ))));
    }
    let added = store
        .write(&add)
        .map_err(|error| with_set_hints(matches, &add, error))?;
    let (followed, done) = staged(
        matches,
        out,
        &added,
        &added.written,
        "Staged domain",
        "is already on",
    )?;
    if let DomainName::Custom { .. } = &added.written.domain.name {
        // The write already landed, so a read that fails only leaves the records to `domain ls`.
        let query = DomainsQuery {
            environment: add.environment.clone(),
            service: Some(add.service.clone()),
        };
        if let Ok(view) = store.try_read(&query)
            && let Some(row) = view
                .domains
                .iter()
                .find(|row| row.domain.name == added.written.domain.name)
        {
            say_dns(row);
        }
    }
    if let Some(gate) = &added.gated_by {
        let domain = added.written.domain.shown();
        match (&added.written.domain.login, &add.login) {
            (Some(_), None) => ui::note(format_args!(
                "{domain} requires Ployz login, like {gate}. Add --login=off to make it public."
            )),
            (None, _) => ui::warn(format!("{domain} is public. {gate} requires Ployz login.")),
            (Some(_), Some(_)) => {}
        }
    }
    followed.say();
    if let Some(free) = &added.free_prefix {
        let service = add.service.as_str();
        ui::hint(&Hint::Next(store::next(
            matches,
            &["domain", "add", service, "--prefix", free.as_str()],
        )));
    }
    Ok(done)
}

fn with_set_hints(matches: &ArgMatches, add: &AddDomain, error: Error) -> Error {
    let report = error.report();
    let field = |key: &str| report.details.get(key).and_then(serde_json::Value::as_str);
    let (RpcErrorCode::Conflict, Some(domain)) = (report.code, field("already_added")) else {
        return error;
    };
    let service = add.service.as_str();
    let mut flags = Vec::new();
    if let Some(port) = matches.get_one::<u16>("port") {
        flags.push(format!("--port={port}"));
    }
    if let Some(login) = matches.get_one::<String>("login") {
        flags.push(format!("--login={login}"));
    }
    for flag in ["login-open", "login-only", "login-user-header"] {
        for value in matches.get_many::<String>(flag).into_iter().flatten() {
            flags.push(format!("--{flag}={value}"));
        }
    }
    let set: Vec<&str> = ["domain", "set", service, domain]
        .into_iter()
        .chain(flags.iter().map(String::as_str))
        .collect();
    let error = error.hint(Hint::Next(store::next(matches, &set)));
    match field("free_prefix") {
        Some(free) => error.hint(Hint::Next(store::next(
            matches,
            &["domain", "add", service, "--prefix", free]
                .into_iter()
                .chain(flags.iter().map(String::as_str))
                .collect::<Vec<_>>(),
        ))),
        None => error,
    }
}

/// A generated domain's prefix as typed; a rejected one is never echoed.
fn prefix_arg(prefix: &str) -> Result<DomainPrefix, Error> {
    DomainPrefix::parse(prefix.trim().to_ascii_lowercase())
        .map_err(|_| Error::usage("Expected one DNS label, like shop"))
}

pub(super) fn set(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let (environment, service) = (
        store::environment(matches)?,
        store::service_name(matches, "service")?,
    );
    let named = required(matches, "prefix")?;
    let port = matches.get_one::<u16>("port").copied();
    let login = login_arg(matches)?.field();
    let store = store::store(root)?;
    let edited = match matches.get_one::<String>("domain") {
        Some(_) => None,
        None => store
            .read(&DomainsQuery {
                environment: environment.clone(),
                service: Some(service.clone()),
            })?
            .domains
            .into_iter()
            .find(|row| row.domain.is_named(&named)),
    };
    let changed = match edited.map(|row| row.domain) {
        Some(domain) => match domain.name {
            DomainName::Custom { hostname } => {
                store
                    .write(&AddDomain {
                        environment,
                        service,
                        hostname: Some(hostname),
                        prefix: None,
                        port: port.map(Some),
                        login,
                        only_add: false,
                    })?
                    .written
            }
            DomainName::Generated { prefix, .. } => store.write(&SetGeneratedDomain {
                environment,
                service,
                domain: Some(named),
                prefix: prefix_arg(&prefix)?,
                port: port.map(Some),
                login,
            })?,
        },
        None => store.write(&SetGeneratedDomain {
            environment,
            service,
            domain: matches.get_one::<String>("domain").cloned(),
            prefix: prefix_arg(&named)?,
            port: port.map(Some),
            login,
        })?,
    };
    let (followed, done) = staged(
        matches,
        out,
        &changed,
        &changed,
        match changed.domain.name {
            DomainName::Generated { .. } => "Staged generated domain",
            DomainName::Custom { .. } => "Staged domain",
        },
        "already reaches",
    )?;
    followed.say();
    Ok(done)
}

pub(super) fn remove(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let remove = RemoveDomain {
        environment: store::environment(matches)?,
        domain: required(matches, "domain")?,
    };
    let removed = store::store(root)?.write(&remove)?;
    let (followed, done) = staged(
        matches,
        out,
        &removed,
        &removed,
        "Staged removal of domain",
        "is already off",
    )?;
    followed.say();
    Ok(done)
}

pub(super) fn list(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let service = matches
        .get_one::<String>("service")
        .map(|_| store::service_name(matches, "service"))
        .transpose()?;
    let query = DomainsQuery {
        environment: store::environment(matches)?,
        service,
    };
    let view = store::store(root)?.read_domains(&query)?;
    let next = view
        .domains
        .iter()
        .find_map(|row| next(matches, row.action.as_ref()));
    let mut table = Table::new(
        ["DOMAIN", "SERVICE", "PORT", "STATUS", "REASON"],
        format!(
            "No domains in {}/{} yet.",
            view.environment.project, view.environment.name
        ),
    );
    for row in &view.domains {
        table.row(cells(row));
    }
    let next = Next::new(&view, next);
    let done = out.list(&next, &table)?;
    for row in &view.domains {
        say_dns(row);
    }
    if view.domains.is_empty() {
        ui::hint(&Hint::Next(store::next(
            matches,
            &["domain", "add", "SERVICE"],
        )));
    }
    next.say();
    Ok(done)
}

pub(super) fn check(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let query = DomainQuery {
        environment: store::environment(matches)?,
        domain: required(matches, "domain")?,
    };
    let view = store::store(root)?.read_domains(&query)?;
    let next = next(matches, view.domain.action.as_ref());
    let row = &view.domain;
    let [domain, service, port, status, reason] = cells(row);
    let login = row
        .domain
        .login
        .as_ref()
        .map(|login| LoginShown(login).to_string())
        .unwrap_or_default();
    let record = Fields::new()
        .field("domain", domain)
        .field("service", service)
        .field("port", port)
        .field("login", login)
        .field("status", status)
        .field("reason", reason);
    let next = Next::new(&view, next);
    let done = out.fields(&next, &record)?;
    say_dns(row);
    next.say();
    Ok(done)
}

/// A staged domain change, answering `ployz deploy` to ship it when it changed
/// anything. A change that was already so says nothing changed: `already` joins the
/// domain to its Service, as in `example.com is already on web`. `written` is what
/// `--json` prints.
fn staged<'a, T: serde::Serialize>(
    matches: &'a ArgMatches,
    out: ui::Answer,
    written: &'a T,
    result: &'a DomainStaged,
    what: &str,
    already: &str,
) -> Result<(Next<'a, T>, ui::Done), Error> {
    let (shown, service) = (result.domain.shown(), &result.domain.service);
    StagedReport::of(
        matches,
        result,
        format!("{what} {shown} on {service}"),
        format!("{shown} {already} {service}"),
        Then::Deploy,
    )
    .shown(written)
    .reply_changes(out, || {
        for reference in &result.broken {
            ui::stream(format_args!("  {}", store::broken_line(matches, reference)));
        }
    })
}

/// The command a domain's action names, when it names one.
fn next(matches: &ArgMatches, action: Option<&DomainAction>) -> Option<String> {
    match action? {
        DomainAction::Deploy => Some(store::next(matches, &["deploy"])),
        DomainAction::AddServer => Some("ployz server add USER@HOST".to_owned()),
        DomainAction::Dns { .. } => None,
    }
}

fn cells(row: &DomainRow) -> [Cell; 5] {
    let status = match row.status {
        DomainStatus::Ready => Cell::status("ready", Tone::Good),
        DomainStatus::SettingUp => Cell::status("setting up", Tone::Change),
        DomainStatus::NeedsAttention => Cell::status("needs attention", Tone::Bad),
    };
    [
        Cell::from(row.domain.shown().to_string()),
        Cell::from(row.domain.service.to_string()),
        Cell::from(
            row.domain
                .port
                .map(|port| port.to_string())
                .unwrap_or_default(),
        ),
        status,
        Cell::from(row.reason.clone().unwrap_or_default()),
    ]
}

/// The records that point a domain here, one per stderr line, until it is ready.
fn say_dns(row: &DomainRow) {
    if row.status != DomainStatus::Ready {
        for record in &row.records {
            ui::note(format_args!(
                "Add DNS for {}: {} {} {}",
                row.domain.shown(),
                record.kind,
                record.name,
                record.value
            ));
        }
    }
}
