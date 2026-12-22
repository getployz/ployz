//! `ployz plan` and `ployz apply`: the changes that make an Environment run what
//! `ployz.ts` declares, shown against what its Servers run, or staged for `ployz deploy`.
//!
//! The CLI applies a Service's image, start command, replicas (by region too), variables,
//! healthcheck, limits, pre-deploy command, restart policy, stop settings, domains and
//! config files, and removes a Service `ployz.ts` no longer declares. It refuses what it
//! can't apply yet, naming it: builds from a repository, templates, an order after other
//! Services, generated or elsewhere values, and Volumes. A generated domain only Ployz
//! Cloud makes, so `domain.generated()` keeps the one the Service has. A Sealed variable
//! set with `ployz set --secret` stays, since `ployz.ts` holds no secret.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::config::ServiceRouteLogin;
use ployz_core::patch::{Edit, Patch, ServiceChange, overlay};
use ployz_core::{
    ConfigMount, ConfigSpec, ContainerPath, EnvValue, EnvironmentName, Hint, IngressHost,
    PortPublication, ProjectName, RequestedServiceSpec, RpcErrorCode, ServiceConfigGraph,
    ServiceName,
};
use ployz_project::{EvalError, Evaluation, Modules};
use serde_json::{Value, json};

use super::authoring::{Authoring, Named, Typed};
use super::domain::{Held, LoginAsk};
use super::setting::Setting;
use super::{Error, leaf_matches, place, review, runtime};
use crate::cli::{base, value};
use crate::ui::{self, Answer, Done};

const FILE: &str = "ployz.ts";

pub(super) fn plan_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Show what makes an Environment run what ployz.ts declares",
    ))
    .arg(file_arg())
    .arg(super::unavailable::unbuilt_switch("detailed-exit-code"))
    .arg(super::unavailable::unbuilt_value("out", "PATH"))
}

pub(super) fn apply_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Stage what makes an Environment run what ployz.ts declares; ployz deploy ships it",
    ))
    .arg(file_arg())
    .arg(super::unavailable::unbuilt_value("plan", "PATH"))
}

fn file_arg() -> clap::Arg {
    value("file", None)
        .value_name("PATH")
        .value_parser(clap::value_parser!(PathBuf))
        .help("ployz.ts to read [default: the nearest one]")
}

/// One Service as `ployz.ts` declares it, in what the CLI applies.
#[derive(Debug, PartialEq)]
struct Declared {
    name: ServiceName,
    image: String,
    start: Option<String>,
    replicas: Option<String>,
    env: BTreeMap<String, String>,
    /// Each Setting the file owns besides those, as it sets it, `None` where it sets none.
    settings: Vec<(Setting, Option<String>)>,
    domains: Vec<(IngressHost, Ask)>,
    /// `Some` when it declares a generated domain.
    generated: Option<Ask>,
}

/// What `ployz.ts` asks of one domain.
#[derive(Clone, Debug, PartialEq)]
struct Ask {
    /// `None` when the file gives no port.
    port: Option<NonZeroU16>,
    login: LoginAsk,
}

impl Ask {
    /// `port` with this asked of it, when it publishes a domain.
    fn land(&self, port: &mut PortPublication) {
        if let PortPublication::Ingress {
            container_port,
            login,
            ..
        } = port
        {
            *container_port = self.port.unwrap_or(*container_port);
            *login = self.login.kept(login.as_ref());
        }
    }
}

impl Declared {
    /// Whether `port` is already what the file, which declares `services`, asks of its
    /// domain on any of them; `label` finds this one's generated domain.
    fn agrees(&self, port: &PortPublication, services: &[Self], label: &str) -> bool {
        let PortPublication::Ingress { hostname, .. } = port else {
            return true;
        };
        let ask = (services.iter().flat_map(|service| &service.domains))
            .find_map(|(host, ask)| (host == hostname).then_some(ask))
            .or_else(|| (self.generated.as_ref()).filter(|_| is_generated(hostname, label)));
        let mut landed = port.clone();
        if let Some(ask) = ask {
            ask.land(&mut landed);
        }
        landed == *port
    }
}

/// The Settings `ployz.ts` owns by its field, in the order they stage: a pre-deploy
/// command before its timeout.
const OWNED: [(&str, Setting); 8] = [
    ("healthcheck", Setting::Healthcheck),
    ("cpuLimit", Setting::CpuLimit),
    ("memLimit", Setting::MemLimit),
    ("restartPolicy", Setting::RestartPolicy),
    ("preDeployCommand", Setting::PreDeployCommand),
    ("preDeployTimeout", Setting::PreDeployTimeout),
    ("stopGracePeriod", Setting::StopGracePeriod),
    ("stopSignal", Setting::StopSignal),
];

/// The Project `ployz.ts` names, and its Services.
#[derive(Debug, PartialEq)]
struct Project {
    name: ProjectName,
    services: Vec<Declared>,
    configs: Vec<Config>,
}

/// A `config()`: a folder of files, mounted into Services at a directory each. Each
/// Service holds its own copy, a file `KEY/NAME` at `DIR/NAME`, as Ployz always lowered one.
#[derive(Debug, PartialEq)]
struct Config {
    key: String,
    files: Vec<(String, Vec<u8>)>,
    mounts: Vec<(ServiceName, String)>,
}

pub(super) fn plan(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["detailed-exit-code", "out"])?;
    let (project, environment) = read(root)?;
    runtime()?.block_on(async {
        let authoring = Authoring::open_at(root, &project.name, &environment).await?;
        let patch = changes(
            &authoring,
            &project,
            &environment,
            &authoring.staged().await?,
        )?;
        let base = authoring.base();
        let landed = overlay(&patch, &base);
        let rows = review::rows(&patch, &landed, &base);
        let namespace = &authoring.namespace;
        let table = review::table(
            &rows,
            &landed.conflicts,
            format!("{namespace} already runs what {FILE} declares."),
        );
        Ok(out.fanout(
            "plan",
            &json!({ "namespace": namespace, "changes": rows }),
            &authoring.gaps(),
            || {
                ui::rows(&table);
                if !rows.is_empty() {
                    ui::hint(&Hint::Next("ployz apply".into()));
                }
            },
        )?)
    })
}

pub(super) fn apply(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["plan"])?;
    let (project, environment) = read(root)?;
    runtime()?.block_on(async {
        let authoring = Authoring::open_at(root, &project.name, &environment).await?;
        let planned = changes(
            &authoring,
            &project,
            &environment,
            &authoring.staged().await?,
        )?;
        let namespace = &authoring.namespace;
        authoring
            .staging
            .update(namespace, |patch| {
                for service in &project.services {
                    let label = generated_label(&service.name, &environment, &project.name);
                    keeps_stated(patch, &planned, &project.services, service, &label)?;
                }
                for (id, change) in planned.services() {
                    match change {
                        ServiceChange::Edit { name, edits } => {
                            for edit in edits {
                                keeps_staged(patch, id, name, edit)?;
                                patch.stage(*id, name.clone(), edit.clone());
                            }
                        }
                        ServiceChange::Remove { name } => patch.remove(*id, name.clone()),
                    }
                }
                for draft in planned.new_services() {
                    patch.put_new(draft.clone());
                }
                Ok::<_, Error>(())
            })
            .await?;
        let changed: Vec<String> = (planned.services().values())
            .map(|change| change.name().to_string())
            .chain(
                planned
                    .new_services()
                    .iter()
                    .map(|draft| draft.name.to_string()),
            )
            .collect();
        let sentence = match changed.is_empty() {
            true => format!("{namespace} already runs what {FILE} declares; nothing was staged."),
            false => authoring.said_staged(&changed.join(", ")),
        };
        Ok(out.done(
            &json!({ "namespace": namespace, "staged": changed }),
            sentence,
        )?)
    })
}

/// The Patch that takes the Servers from what they run in the Environment to `project`. A
/// login only `staged` is one a new domain can take.
fn changes(
    authoring: &Authoring,
    project: &Project,
    environment: &EnvironmentName,
    staged: &Patch,
) -> Result<Patch, Error> {
    let base = authoring.base();
    let held = super::domain::held(&base, staged);
    let mut patch = Patch::empty(authoring.namespace.clone());
    let declared: BTreeSet<&ServiceName> = project
        .services
        .iter()
        .map(|service| &service.name)
        .collect();
    for service in &project.services {
        let running = base.services().any(|(_, name, _)| *name == service.name);
        let named = match running {
            true => authoring.named(&base, &patch, service.name.as_str())?,
            false => Named::Draft(Box::new(super::setting::draft(
                &service.name,
                &service.image,
            ))),
        };
        let settings = declared_settings(service, &named);
        if let Named::Running { specs, .. } = &named {
            for reset in resets(service, &settings, specs) {
                ui::warn(format!(
                    "{}.{reset} isn't in {FILE}, so this puts it back to its default.",
                    service.name
                ));
            }
        }
        stage_all(authoring, &mut patch, &named, settings)?;
        // A variable the file dropped goes, once its other settings are landed.
        let staged = match &named {
            Named::Running { id, specs, .. } => (specs.iter())
                .map(|spec| super::setting::with_staged(spec, &patch, *id))
                .collect(),
            Named::Draft(_) => Vec::new(),
        };
        let dropped = dropped_vars(service, &staged)
            .into_iter()
            .map(|key| (Setting::Var(key), Typed::Unset))
            .collect();
        stage_all(authoring, &mut patch, &named, dropped)?;
        let named = match running {
            true => authoring.named(&base, &patch, service.name.as_str())?,
            false => (patch.new_services().iter())
                .find(|draft| draft.name == service.name)
                .map(|draft| Named::Draft(Box::new(draft.clone())))
                .expect("staged above"),
        };
        let label = generated_label(&service.name, environment, &project.name);
        let (configs, mounts) = files_of(project, &service.name)?;
        let mut kept = (BTreeSet::new(), BTreeSet::new());
        Authoring::reshape(&mut patch, named, "domains and config files", |spec| {
            let (ports, domains) = ports(spec, service, &label, &held)?;
            spec.ports = ports;
            kept.0.extend(domains);
            kept.1.extend(declare_files(spec, &configs, &mounts)?);
            Ok(())
        })?;
        let name = &service.name;
        for domain in kept.0 {
            ui::warn(format!(
                "{name}'s {domain} isn't in {FILE}, so it stays; ployz domain rm {domain} removes it."
            ));
        }
        for file in kept.1 {
            ui::warn(format!(
                "{name}'s config file {file} isn't in {FILE}, so it stays; ployz config rm {name} {file} removes it."
            ));
        }
    }
    for (id, name, specs) in base.services() {
        if declared.contains(name) {
            continue;
        }
        // ployz.ts can't declare its Volumes or secrets, so it can't bring them back.
        let holds_data = specs.iter().any(|spec| {
            spec.mount_graph
                .volume_graph()
                .has_mounted_provisioned_volume()
                || spec.container.environment.values().any(EnvValue::is_sealed)
        });
        if holds_data {
            ui::warn(format!(
                "{name} isn't in {FILE} but holds Volumes or secrets it can't declare, so it stays; ployz service rm {name} removes it."
            ));
            continue;
        }
        patch.remove(id, name.clone());
    }
    Ok(patch)
}

fn stage_all(
    authoring: &Authoring,
    patch: &mut Patch,
    named: &Named,
    settings: Vec<(Setting, Typed)>,
) -> Result<(), Error> {
    for (setting, typed) in settings {
        // A draft takes each edit on top of the last.
        let named = match named {
            Named::Draft(draft) => (patch.new_services().iter())
                .find(|staged| staged.name == draft.name)
                .cloned()
                .map_or_else(|| named.clone(), |draft| Named::Draft(Box::new(draft))),
            running @ Named::Running { .. } => running.clone(),
        };
        authoring.stage(patch, named, &setting, typed)?;
    }
    Ok(())
}

/// What `service` sets, in staging order: variables before the settings that read them,
/// such as an HTTP check that probes PORT. A setting the file can declare but doesn't goes
/// back to its default on a running Service, except a healthcheck it never had set.
fn declared_settings(service: &Declared, named: &Named) -> Vec<(Setting, Typed)> {
    let mut settings = vec![
        (Setting::Image, Typed::Text(service.image.clone())),
        (
            Setting::Command,
            service.start.clone().map_or(Typed::Unset, Typed::Text),
        ),
    ];
    if let Some(replicas) = &service.replicas {
        settings.push((Setting::Replicas, Typed::Text(replicas.clone())));
    }
    for (key, value) in &service.env {
        settings.push((Setting::Var(key.clone()), Typed::Text(value.clone())));
    }
    for (setting, declared) in &service.settings {
        let typed = match (declared, named) {
            (Some(text), _) => Typed::Text(text.clone()),
            // A new Service starts with every default.
            (None, Named::Draft(_)) => continue,
            // No healthcheck declared leaves the image's own, unless one was set.
            (None, Named::Running { specs, .. })
                if *setting == Setting::Healthcheck
                    && specs.iter().all(|spec| {
                        matches!(
                            spec.container.healthcheck,
                            None | Some(ployz_core::HealthcheckSpec::Disabled)
                        )
                    }) =>
            {
                continue;
            }
            (None, Named::Running { .. }) => Typed::Unset,
        };
        settings.push((setting.clone(), typed));
    }
    settings
}

/// The settings the file leaves out that `specs` hold a value of, which `settings` put
/// back to their default.
fn resets(
    service: &Declared,
    settings: &[(Setting, Typed)],
    specs: &[ployz_core::RequestedServiceSpec],
) -> Vec<Setting> {
    (settings.iter())
        .filter(|(setting, typed)| {
            *typed == Typed::Unset
                && service.settings.iter().any(|(owned, _)| owned == setting)
                && specs.iter().any(|spec| {
                    (setting.edits(spec, super::setting::To::Unset))
                        .is_ok_and(|edits| !edits.is_empty())
                })
        })
        .map(|(setting, _)| setting.clone())
        .collect()
}

/// The plain variables `staged`, the running specs with the file's settings landed, hold
/// and the file doesn't declare. Unsetting a PORT an HTTP check reads gives it the default
/// port again, as a Deploy of that check does, so a second apply changes nothing.
fn dropped_vars(
    service: &Declared,
    staged: &[ployz_core::RequestedServiceSpec],
) -> BTreeSet<String> {
    (staged.iter())
        .flat_map(|spec| spec.container.environment.iter())
        .filter(|(key, value)| !value.is_sealed() && !service.env.contains_key(*key))
        .map(|(key, _)| key.clone())
        .collect()
}

/// Refuse `planned` when it would change or drop a domain or config mount that `staged`
/// holds for Service `id`: the plan was made from what runs, so staging it on top would
/// quietly undo what a person staged, such as a `ployz domain add` not yet deployed.
fn keeps_staged(
    staged: &Patch,
    id: &ployz_core::ServiceId,
    name: &ServiceName,
    planned: &Edit,
) -> Result<(), Error> {
    let Some(ServiceChange::Edit { edits, .. }) = staged.services().get(id) else {
        return Ok(());
    };
    let field = planned.field();
    let Some(held) = edits.iter().find(|edit| edit.field() == field) else {
        return Ok(());
    };
    let dropped = if let (Edit::Ports(held), Edit::Ports(planned)) = (held, planned) {
        (held.to.iter())
            .find(|port| !held.from.contains(port) && !planned.to.contains(port))
            .map(|port| match port {
                PortPublication::Ingress { hostname, .. } => format!("domain {hostname}"),
                PortPublication::Host { published_port, .. } => format!("port {published_port}"),
            })
    } else if let (Edit::ConfigMounts(held), Edit::ConfigMounts(planned)) = (held, planned) {
        (held.to.iter())
            .find(|mount| !held.from.contains(mount) && !planned.to.contains(mount))
            .map(|mount| format!("mount of {}", mount.config_name))
    } else {
        None
    };
    match dropped {
        None => Ok(()),
        Some(what) => Err(Error::conflict(format!(
            "{FILE} would undo {name}'s staged {what}; deploy or discard it first. Nothing was staged."
        ))
        .hint(Hint::Inspect("ployz diff".into()))),
    }
}

/// Refuse a staged change to one of `service`'s domains that differs from what the file asks
/// of it when `planned` leaves its ports alone: the staged change would ship instead.
fn keeps_stated(
    staged: &Patch,
    planned: &Patch,
    services: &[Declared],
    service: &Declared,
    label: &str,
) -> Result<(), Error> {
    let ports = |edits: &[Edit]| {
        edits.iter().find_map(|edit| {
            if let Edit::Ports(change) = edit {
                Some(change.clone())
            } else {
                None
            }
        })
    };
    for (id, change) in staged.services() {
        let ServiceChange::Edit { name, edits } = change else {
            continue;
        };
        let replanned = matches!(planned.services().get(id), Some(ServiceChange::Edit { edits, .. }) if ports(edits).is_some());
        let Some(held) = ports(edits).filter(|_| *name == service.name && !replanned) else {
            continue;
        };
        let to = (held.from.iter())
            .chain(
                held.to
                    .iter()
                    .filter(|port| service.agrees(port, services, label)),
            )
            .cloned()
            .collect();
        let file = Edit::Ports(ployz_core::patch::Change {
            from: held.from.clone(),
            to,
        });
        keeps_staged(staged, id, name, &file)?;
    }
    Ok(())
}

/// `spec`'s ports with the domains `service` declares: a declared domain is added, or takes
/// the port and login `ployz.ts` gives, and a generated domain must already be there. A new
/// domain the file gives no login takes the one `ployz domain add` would: its hostname's own
/// on any Service in `held`, else its Service's once every other login has landed, so the
/// order of the file's domains changes nothing. A domain the file doesn't name stays,
/// returned so the caller can say so.
fn ports(
    spec: &RequestedServiceSpec,
    service: &Declared,
    label: &str,
    held: &[Held],
) -> Result<(Vec<PortPublication>, Vec<IngressHost>), Error> {
    let name = &service.name;
    let mut ports = spec.ports.clone();
    let ingress = |port: &PortPublication| match port {
        PortPublication::Ingress { hostname, .. } => Some(hostname.clone()),
        PortPublication::Host { .. } => None,
    };
    let mut wanted: Vec<(IngressHost, Ask)> = service.domains.clone();
    if let Some(ask) = &service.generated {
        let generated: Vec<IngressHost> = (spec.ports.iter())
            .filter_map(ingress)
            .filter(|hostname| is_generated(hostname, label))
            .collect();
        if generated.is_empty() {
            return Err(Error::coded(
                RpcErrorCode::Unsupported,
                format!(
                    "{FILE} gives {name} a generated domain, which only Ployz Cloud makes: generate it on {name} in the dashboard, then apply again. Nothing was staged."
                ),
            ));
        }
        wanted.extend(
            (generated.into_iter())
                .filter(|host| service.domains.iter().all(|(named, _)| named != host))
                .map(|host| (host, ask.clone())),
        );
    }
    let fallback = default_port(spec);
    let mut unsaid = Vec::new();
    for (host, ask) in &wanted {
        let publication = ports.iter_mut().find(
            |port| matches!(port, PortPublication::Ingress { hostname, .. } if hostname == host),
        );
        if let Some(publication) = publication {
            ask.land(publication);
            continue;
        }
        let own = super::domain::own(held, host).map(|own| own.login());
        if ask.login == LoginAsk::Unsaid && own.is_none() {
            unsaid.push(host);
        }
        ports.push(super::domain::new_domain(
            host.clone(),
            ask.port.unwrap_or(fallback),
            ask.login.added(own),
        ));
    }
    let shared = super::domain::inherited(&ports).map(|shared| shared.login());
    for port in &mut ports {
        if let PortPublication::Ingress {
            hostname, login, ..
        } = port
            && unsaid.contains(&&*hostname)
        {
            login.clone_from(&shared);
        }
    }
    let kept = (spec.ports.iter())
        .filter_map(ingress)
        .filter(|held| !wanted.iter().any(|(host, _)| host == held))
        .collect();
    Ok((ports, kept))
}

/// `spec`'s config files with `configs` and their `mounts` declared on top: a declared file
/// takes its content in place or joins the end, as a staged edit lands, and its mounts are
/// the declared ones. A file the file doesn't name stays, returned so the caller can say so.
fn declare_files(
    spec: &mut RequestedServiceSpec,
    configs: &[ConfigSpec],
    mounts: &[ConfigMount],
) -> Result<Vec<String>, Error> {
    let name = spec.name.clone();
    let declared = |file: &str| configs.iter().any(|config| config.name == file);
    let mut files = spec.configs().to_vec();
    let kept = (files.iter())
        .filter(|held| !declared(&held.name))
        .map(|held| held.name.clone())
        .collect();
    for config in configs {
        match files.iter_mut().find(|held| held.name == config.name) {
            Some(held) => held.content.clone_from(&config.content),
            None => files.push(config.clone()),
        }
    }
    let mut held_mounts = spec.config_mounts().to_vec();
    held_mounts.retain(|mount| !declared(&mount.config_name));
    held_mounts.extend(mounts.iter().cloned());
    let graph = ServiceConfigGraph::parse(files, held_mounts).map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("{FILE} gives {name} config files that clash."),
            error,
        )
    })?;
    spec.set_config_graph(graph).map_err(|error| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("{FILE} mounts two things at one path in {name}."),
            error,
        )
    })?;
    Ok(kept)
}

/// The port a new domain reaches when `ployz.ts` gives none: the Service's `PORT`, else 80.
fn default_port(spec: &RequestedServiceSpec) -> NonZeroU16 {
    spec.container
        .environment
        .get("PORT")
        .and_then(EnvValue::text)
        .and_then(|text| text.parse().ok())
        .unwrap_or(NonZeroU16::new(80).expect("80 is nonzero"))
}

/// Whether `host` is a domain Ployz Cloud generated: one under `ployz.app`, which no custom
/// domain can be, or one whose first label is the Service's `label`.
fn is_generated(host: &IngressHost, label: &str) -> bool {
    host.as_str().ends_with(".ployz.app") || host.as_str().split('.').next() == Some(label)
}

/// The label a generated domain starts with, as the dashboard makes it: the Service, its
/// Environment and its Project, as one DNS label.
fn generated_label(
    service: &ServiceName,
    environment: &EnvironmentName,
    project: &ProjectName,
) -> String {
    let joined = format!("{service}-{environment}-{project}").to_ascii_lowercase();
    let mut label = String::new();
    for c in joined.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if !(c == '-' && label.ends_with('-')) {
            label.push(c);
        }
    }
    let label: String = label.trim_matches('-').chars().take(63).collect();
    label.trim_end_matches('-').to_owned()
}

/// The config files and mounts `project` gives `service`.
fn files_of(
    project: &Project,
    service: &ServiceName,
) -> Result<(Vec<ConfigSpec>, Vec<ConfigMount>), Error> {
    let mut configs = Vec::new();
    let mut mounts = Vec::new();
    for config in &project.configs {
        for (_, dir) in config.mounts.iter().filter(|(to, _)| to == service) {
            for (file, content) in &config.files {
                let name = format!("{}/{file}", config.key);
                if !configs.iter().any(|held: &ConfigSpec| held.name == name) {
                    configs.push(ConfigSpec {
                        name: name.clone(),
                        content: content.clone(),
                    });
                }
                let target = format!("{}/{file}", dir.trim_end_matches('/'));
                mounts.push(ConfigMount {
                    config_name: name,
                    target: Some(ContainerPath::parse(&target).map_err(|_| {
                        Error::usage(format!(
                            "{FILE} mounts config {} into {service} at {dir}, which isn't an absolute path.",
                            config.key
                        ))
                    })?),
                    uid: Some(0),
                    gid: Some(0),
                    mode: Some(0o444),
                });
            }
        }
    }
    configs.sort_by(|left, right| left.name.cmp(&right.name));
    Ok((configs, mounts))
}

/// Read and run `ployz.ts`, and the Environment `--env` names, `production` by default.
fn read(root: &ArgMatches) -> Result<(Project, EnvironmentName), Error> {
    let matches = leaf_matches(root);
    let scope = crate::scope::Scope::flags(matches)?.at();
    let environment = scope
        .environment
        .unwrap_or_else(|| EnvironmentName::parse("production").expect("a valid name"));
    let file = match matches.get_one::<PathBuf>("file") {
        Some(file) => std::path::absolute(file)?,
        None => nearest()?,
    };
    let dir = file.parent().unwrap_or(Path::new("/")).to_owned();
    let root_dir = git_root(&dir).unwrap_or_else(|| dir.clone());
    let relative = file.strip_prefix(&root_dir).unwrap_or(&file).to_owned();
    let modules = Modules::read(&root_dir, &relative).map_err(eval_error)?;
    if !modules.uses().is_empty() {
        return Err(unsupported("use() of a catalog template"));
    }
    let declared = ployz_project::evaluate(&Evaluation {
        modules: &modules,
        env: json!({ "name": environment }),
        catalog: BTreeMap::new(),
    })
    .map_err(eval_error)?;
    let project = project(&declared)?;
    if let Some(named) = &scope.project
        && *named != project.name
    {
        return Err(Error::usage(format!(
            "{FILE} declares Project {}, not {named}.",
            project.name
        )));
    }
    Ok((project, environment))
}

/// What the CLI applies of an evaluated `ployz.ts`, refusing anything it can't apply.
fn project(declared: &Value) -> Result<Project, Error> {
    let name = declared["name"].as_str().unwrap_or_default();
    let name = ProjectName::parse(name).map_err(|_| {
        Error::usage(format!(
            "{FILE} names Project `{name}`; a Project name is 3 to 63 lowercase letters, digits and single hyphens."
        ))
    })?;
    for (key, what) in [("volumes", "Volumes"), ("inputs", "values set elsewhere")] {
        if declared[key]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            return Err(unsupported(what));
        }
    }
    let services: Vec<Declared> = (declared["services"].as_array().into_iter().flatten())
        .map(service)
        .collect::<Result<_, _>>()?;
    let configs = (declared["configs"].as_array().into_iter().flatten())
        .map(|declared| config(declared, &services))
        .collect::<Result<_, _>>()?;
    Ok(Project {
        name,
        services,
        configs,
    })
}

fn config(declared: &Value, services: &[Declared]) -> Result<Config, Error> {
    let key = declared["key"].as_str().unwrap_or_default().to_owned();
    let mut files = Vec::new();
    for file in declared["files"].as_array().into_iter().flatten() {
        let name = file["name"].as_str().unwrap_or_default();
        let content = file["content"].as_str().unwrap_or_default();
        if content.len() > super::config_item::MAX_FILE {
            return Err(Error::usage(format!(
                "{FILE}'s config {key} holds {name}, which is over 24 KiB, the most a config file holds."
            )));
        }
        super::config_item::refuse_references(
            &format!("config {key}'s {name}"),
            content.as_bytes(),
        )?;
        files.push((name.to_owned(), content.as_bytes().to_vec()));
    }
    let mut mounts = Vec::new();
    for mount in declared["mounts"].as_array().into_iter().flatten() {
        let to = mount["service"].as_str().unwrap_or_default();
        let service = (services.iter())
            .find(|service| service.name.as_str() == to)
            .ok_or_else(|| {
                Error::usage(format!(
                    "{FILE} mounts config {key} into {to}, which it doesn't declare."
                ))
            })?;
        let dir = mount["path"].as_str().unwrap_or_default().to_owned();
        mounts.push((service.name.clone(), dir));
    }
    Ok(Config { key, files, mounts })
}

fn service(declared: &Value) -> Result<Declared, Error> {
    let key = declared["key"].as_str().unwrap_or_default();
    let name = ServiceName::parse(key)?;
    let present = |field: &str| match &declared[field] {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
    };
    for (field, what) in [
        ("build", "a build"),
        ("template", "a template"),
        ("after", "an order after other Services"),
        ("replaceEntrypoint", "a replaced entrypoint"),
    ] {
        if present(field) {
            return Err(unsupported(&format!("{what} on {name}")));
        }
    }
    let image = match &declared["source"] {
        source if source["kind"] == "image" => {
            source["image"].as_str().unwrap_or_default().to_owned()
        }
        _ => return Err(unsupported(&format!("building {name} from a repository"))),
    };
    let start = match &declared["startCommand"] {
        Value::Null => None,
        Value::String(command) => Some(command.clone()),
        Value::Array(words) => Some(shell_words::join(words.iter().filter_map(Value::as_str))),
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
            return Err(unsupported(&format!("{name}'s start command")));
        }
    };
    let text = |value: &Value| match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            Some(other.to_string())
        }
    };
    let replicas = text(&declared["replicas"]);
    let settings = (OWNED.iter())
        .map(|(field, setting)| (setting.clone(), text(&declared[*field])))
        .collect();
    let mut env = BTreeMap::new();
    for (key, entry) in declared["env"].as_object().into_iter().flatten() {
        let text = entry["value"].as_str().unwrap_or_default();
        if text.contains("${{")
            || entry
                .get("exported")
                .is_some_and(|exported| !exported.is_null())
        {
            return Err(unsupported(&format!(
                "{name}.env.{key}, a generated, referenced or exported value"
            )));
        }
        env.insert(key.clone(), text.to_owned());
    }
    let generated_login = declared["public"].get("login").unwrap_or(&Value::Null);
    let mut domains = Vec::new();
    for domain in declared["domains"].as_array().into_iter().flatten() {
        let typed = domain["hostname"].as_str().unwrap_or_default();
        let host = IngressHost::parse(typed).map_err(|_| {
            Error::usage(format!(
                "{FILE} gives {name} the domain `{typed}`, which isn't a lowercase hostname."
            ))
        })?;
        if domains.iter().any(|(held, _)| *held == host) {
            return Err(Error::usage(format!(
                "{FILE} gives {name} the domain {host} twice; keep one."
            )));
        }
        let login = match &domain["login"] {
            Value::Null => generated_login,
            login @ (Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_)) => login,
        };
        let ask = Ask {
            port: port_of(&domain["port"], &name)?,
            login: login_of(login, &format!("{name}'s {host}"))?,
        };
        domains.push((host, ask));
    }
    let generated = match &declared["public"] {
        Value::Null => None,
        public @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => Some(Ask {
            port: port_of(&public["port"], &name)?,
            login: login_of(generated_login, &format!("{name}'s generated domain"))?,
        }),
    };
    Ok(Declared {
        name,
        image,
        start,
        replicas,
        env,
        settings,
        domains,
        generated,
    })
}

/// What a domain's `login` asks: `true` gates every path, an object the paths it names.
fn login_of(login: &Value, domain: &str) -> Result<LoginAsk, Error> {
    fn refused(domain: &str, error: impl std::error::Error + Send + Sync + 'static) -> Error {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("{FILE} gives {domain} a login Ployz can't ask for."),
            error,
        )
    }
    let asked = match login {
        Value::Null => return Ok(LoginAsk::Unsaid),
        Value::Bool(false) => return Ok(LoginAsk::Off),
        Value::Bool(true) => ServiceRouteLogin::default(),
        asked @ (Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_)) => {
            serde_json::from_value(asked.clone()).map_err(|error| refused(domain, error))?
        }
    };
    LoginAsk::on(&asked).map_err(|error| refused(domain, error))
}

fn port_of(port: &Value, name: &ServiceName) -> Result<Option<NonZeroU16>, Error> {
    match port {
        Value::Null => Ok(None),
        port @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => port
            .as_u64()
            .and_then(|port| u16::try_from(port).ok())
            .and_then(NonZeroU16::new)
            .map(Some)
            .ok_or_else(|| {
                Error::usage(format!(
                    "{FILE} gives a domain of {name} the port {port}; a port is 1 to 65535."
                ))
            }),
    }
}

fn unsupported(what: &str) -> Error {
    Error::coded(
        RpcErrorCode::Unsupported,
        format!("{FILE} declares {what}, which the CLI doesn't apply yet; nothing was staged."),
    )
    .hint(Hint::Next("ployz set SERVICE.SETTING=VALUE".into()))
}

fn eval_error(error: EvalError) -> Error {
    Error::caused(
        RpcErrorCode::InvalidArgument,
        format!("{FILE} didn't run."),
        error,
    )
}

fn nearest() -> Result<PathBuf, Error> {
    let here = std::env::current_dir()?;
    here.ancestors()
        .map(|dir| dir.join(FILE))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            Error::not_found(format!("No {FILE} here or in any folder above."))
                .hint(Hint::Next("ployz plan --file PATH".into()))
        })
}

fn git_root(dir: &Path) -> Option<PathBuf> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let root = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !root.is_empty()).then(|| PathBuf::from(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evaluated(source: &str) -> Value {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), source).unwrap();
        ployz_project::evaluate(&Evaluation {
            modules: &Modules::read(dir.path(), Path::new(FILE)).unwrap(),
            env: json!({ "name": "production" }),
            catalog: BTreeMap::new(),
        })
        .unwrap()
    }

    #[test]
    fn an_image_service_is_applied_and_each_unapplied_feature_is_refused_by_name() {
        let shop = evaluated(
            r#"import { project, service } from "ployz";
export default project("shop", { services: [
  service("web", {
    image: "nginx:1.29-alpine",
    start: "nginx -g 'daemon off;'",
    replicas: { fsn: 2 },
    env: { LOG_LEVEL: "info" },
    healthcheck: { path: "/health", timeoutSeconds: 60 },
    cpu: 0.5,
    memory: 1,
    preDeploy: ["npm", "run", "migrate"],
    stopSignal: "SIGINT",
  }),
] });"#,
        );
        let [web] = &project(&shop).unwrap().services[..] else {
            panic!("one Service");
        };
        assert_eq!(web.start.as_deref(), Some("nginx -g 'daemon off;'"));
        assert_eq!(web.replicas.as_deref(), Some(r#"{"fsn":2}"#));
        assert_eq!(
            web.env,
            BTreeMap::from([("LOG_LEVEL".into(), "info".into())])
        );
        let set = |wanted: &Setting| {
            (web.settings.iter())
                .find(|(setting, _)| setting == wanted)
                .and_then(|(_, text)| text.clone())
        };
        // Each value is one `ployz set` takes, so it stages as the same Setting would.
        let mut spec = super::super::setting::draft(&web.name, &web.image);
        for (setting, text) in &web.settings {
            if let Some(text) = text {
                setting
                    .write(&mut spec, super::super::setting::To::Text(text.clone()))
                    .unwrap();
            }
        }
        assert_eq!(set(&Setting::RestartPolicy), None);
        assert_eq!(spec.container.stop_signal.as_deref(), Some("SIGINT"));
        assert_eq!(
            spec.pre_deploy.unwrap().command.as_slice(),
            ["npm", "run", "migrate"]
        );
        assert!(matches!(
            spec.container.healthcheck,
            Some(ployz_core::HealthcheckSpec::Http(ref check)) if check.timeout_seconds == 60
        ));
        assert!(spec.container.resources.cpu_nanos.is_some());
        assert!(spec.container.resources.memory_bytes.is_some());
        for (refused, named) in [
            (r#"service("web", { repo: "acme/web" })"#, "repository"),
            (
                r#"service("web", { image: "x", env: { KEY: secret.generate(32) } })"#,
                "web.env.KEY",
            ),
            (
                r#"service("web", { image: "x", env: { KEY: secret.elsewhere() } })"#,
                "elsewhere",
            ),
            (
                r#"service("web", { image: "x", domains: [domain("app.example.com", { login: { open: ["healthz"] } })] })"#,
                "web's app.example.com a login",
            ),
            (
                r#"service("web", { image: "x", domains: [domain("app.example.com"), domain("app.example.com", { login: true })] })"#,
                "app.example.com twice",
            ),
        ] {
            let source = format!(
                "import {{ project, service, secret, domain }} from \"ployz\";\nexport default project(\"shop\", {{ services: [{refused}] }});"
            );
            let error = project(&evaluated(&source)).unwrap_err().to_string();
            assert!(error.contains(named), "{refused}: {error}");
        }
    }

    fn declared(settings: &[(Setting, Option<&str>)], env: &[(&str, &str)]) -> Declared {
        Declared {
            name: ServiceName::parse("web").unwrap(),
            image: "nginx:1.29-alpine".into(),
            start: None,
            replicas: None,
            env: (env.iter())
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            settings: (settings.iter())
                .map(|(setting, text)| (setting.clone(), text.map(str::to_owned)))
                .collect(),
            domains: Vec::new(),
            generated: None,
        }
    }

    fn running(spec: &ployz_core::RequestedServiceSpec) -> Named {
        Named::Running {
            id: ployz_core::ServiceId::parse("a".repeat(32)).unwrap(),
            name: ServiceName::parse("web").unwrap(),
            specs: vec![spec.clone()],
        }
    }

    /// One apply of `service` on `spec`: what the CLI stages, landed.
    fn applied(
        service: &Declared,
        spec: &ployz_core::RequestedServiceSpec,
    ) -> ployz_core::RequestedServiceSpec {
        let mut spec = spec.clone();
        let write = |spec: &mut ployz_core::RequestedServiceSpec,
                     settings: Vec<(Setting, Typed)>| {
            for (setting, typed) in settings {
                let to = match typed {
                    Typed::Text(text) => super::super::setting::To::Text(text),
                    Typed::Unset => super::super::setting::To::Unset,
                    Typed::Secret(_) => unreachable!("ployz.ts holds no secret"),
                };
                setting.write(spec, to).unwrap();
            }
        };
        let settings = declared_settings(service, &running(&spec));
        write(&mut spec, settings);
        let dropped = dropped_vars(service, std::slice::from_ref(&spec))
            .into_iter()
            .map(|key| (Setting::Var(key), Typed::Unset))
            .collect();
        write(&mut spec, dropped);
        spec
    }

    /// Leaving a setting out resets it: a destructive path, so each branch is pinned.
    #[test]
    fn a_setting_the_file_leaves_out_goes_back_to_its_default_but_an_unset_check_stays() {
        let mut spec =
            super::super::setting::draft(&ServiceName::parse("web").unwrap(), "nginx:1.29-alpine");
        let image_check: ployz_core::HealthcheckSpec =
            serde_json::from_value(json!({"state": "configured", "test": ["CMD", "true"]}))
                .unwrap();
        spec.container.healthcheck = Some(image_check);
        spec.container.resources.cpu_nanos = Some(ployz_core::CpuNanos::from_cpus(2.0).unwrap());
        let silent = declared(
            &[(Setting::Healthcheck, None), (Setting::CpuLimit, None)],
            &[],
        );
        let settings = declared_settings(&silent, &running(&spec));
        assert!(settings.contains(&(Setting::CpuLimit, Typed::Unset)));
        assert_eq!(
            resets(&silent, &settings, &[spec.clone()]),
            [Setting::Healthcheck, Setting::CpuLimit]
        );
        // A check set on the Service goes; the image's own, which no one set, stays.
        spec.container.healthcheck = None;
        assert!(
            !declared_settings(&silent, &running(&spec))
                .iter()
                .any(|(setting, _)| *setting == Setting::Healthcheck)
        );
        // A new Service starts with defaults, so nothing is reset on it.
        let draft = Named::Draft(Box::new(spec));
        assert!(declared_settings(&silent, &draft).len() == 2);
    }

    #[test]
    fn a_check_that_reads_port_probes_the_files_port_and_a_second_apply_changes_nothing() {
        let spec =
            super::super::setting::draft(&ServiceName::parse("web").unwrap(), "nginx:1.29-alpine");
        let check = Some(r#"{"path":"/health"}"#);
        for env in [&[("PORT", "3000")][..], &[]] {
            let service = declared(&[(Setting::Healthcheck, check)], env);
            let once = applied(&service, &spec);
            let Some(ployz_core::HealthcheckSpec::Http(probe)) = &once.container.healthcheck else {
                panic!("an HTTP check");
            };
            let port = env.first().map_or("8080", |(_, port)| *port);
            assert_eq!(probe.port.to_string(), port);
            assert_eq!(
                once.container.environment.get("PORT"),
                Some(&ployz_core::EnvValue::Text(port.into()))
            );
            assert_eq!(applied(&service, &once), once, "{env:?}");
        }
        // Dropping PORT from the file probes the default port again; dropping the check too
        // drops the PORT it set.
        let with_port = applied(
            &declared(&[(Setting::Healthcheck, check)], &[("PORT", "3000")]),
            &spec,
        );
        let dropped = applied(&declared(&[(Setting::Healthcheck, check)], &[]), &with_port);
        assert_eq!(
            dropped.container.environment.get("PORT"),
            Some(&ployz_core::EnvValue::Text("8080".into()))
        );
        let neither = applied(&declared(&[(Setting::Healthcheck, None)], &[]), &dropped);
        assert_eq!(neither.container.environment.get("PORT"), None);
    }

    fn running_with_ports(ports: serde_json::Value) -> RequestedServiceSpec {
        serde_json::from_value(json!({
            "name": "web",
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx", "pull_policy": "missing", "restart": {"name": "unless-stopped"}, "environment": {"PORT": "3000"}},
            "ports": ports,
        }))
        .unwrap()
    }

    fn declared_project(source: &str) -> Project {
        project(&evaluated(&format!(
            "import {{ project, service, domain, config }} from \"ployz\";\nexport default project(\"shop\", {source});"
        )))
        .unwrap()
    }

    fn hosts(ports: &[PortPublication]) -> Vec<(String, u16)> {
        ports
            .iter()
            .filter_map(|port| match port {
                PortPublication::Ingress {
                    hostname,
                    container_port,
                    ..
                } => Some((hostname.to_string(), container_port.get())),
                PortPublication::Host { .. } => None,
            })
            .collect()
    }

    #[test]
    fn declared_domains_are_added_over_https_and_undeclared_ones_stay_named() {
        let generated = json!({"mode": "ingress", "hostname": "web-production-shop.acme-x7q2.ployz.app", "load_balancer_port": 443, "container_port": 8080, "http_protocol": "https"});
        let old = json!({"mode": "ingress", "hostname": "old.example.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https"});
        let spec = running_with_ports(json!([generated, old]));
        let label = generated_label(
            &ServiceName::parse("web").unwrap(),
            &EnvironmentName::parse("production").unwrap(),
            &ProjectName::parse("shop").unwrap(),
        );
        assert_eq!(label, "web-production-shop");
        let shop = declared_project(
            r#"{ services: [service("web", { image: "nginx", domains: [domain.generated({ port: 9000 }), domain("app.example.com")] })] }"#,
        );
        let bare = declared_project(r#"{ services: [service("web", { image: "nginx" })] }"#);
        let [shop, bare] = [&shop, &bare].map(|project| project.services.first().unwrap());

        let (made, kept) = ports(&spec, shop, &label, &[]).unwrap();
        assert_eq!(
            hosts(&made),
            [
                ("web-production-shop.acme-x7q2.ployz.app".into(), 9000),
                ("old.example.com".into(), 3000),
                ("app.example.com".into(), 3000),
            ]
        );
        // The Servers get a certificate only for an https domain.
        let added = made.iter().find(|port| {
            matches!(port, PortPublication::Ingress { hostname, .. } if hostname.as_str() == "app.example.com")
        });
        assert!(matches!(
            added,
            Some(PortPublication::Ingress {
                http_protocol: ployz_core::HttpProtocol::Https,
                ..
            })
        ));
        assert_eq!(kept, [IngressHost::parse("old.example.com").unwrap()]);

        let (made, kept) = ports(&spec, bare, &label, &[]).unwrap();
        assert_eq!(made, spec.ports);
        assert_eq!(kept.len(), 2);

        let none_yet = running_with_ports(json!([old]));
        let error = ports(&none_yet, shop, &label, &[]).unwrap_err().to_string();
        assert!(error.contains("generated domain"), "{error}");
    }

    #[test]
    fn a_domains_login_is_the_files_or_the_one_it_had() {
        let gated = json!({"mode": "ingress_login", "hostname": "admin.example.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https", "login": {}});
        let generated = json!({"mode": "ingress", "hostname": "web-production-shop.acme-x7q2.ployz.app", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https"});
        let spec = running_with_ports(json!([gated, generated]));
        let login = |open: &[&str]| {
            ServiceRouteLogin {
                open: open.iter().map(|path| (*path).to_owned()).collect(),
                ..ServiceRouteLogin::default()
            }
            .lowered()
            .ok()
        };
        let logins =
            |ports: &[PortPublication]| -> Vec<(String, u16, Option<ployz_core::IngressLogin>)> {
                (ports.iter())
                    .filter_map(|port| match port {
                        PortPublication::Ingress {
                            hostname,
                            container_port,
                            login,
                            ..
                        } => Some((hostname.to_string(), container_port.get(), login.clone())),
                        PortPublication::Host { .. } => None,
                    })
                    .collect()
            };
        let admin = |port, login| ("admin.example.com".to_owned(), port, login);
        let app = |login| {
            (
                "web-production-shop.acme-x7q2.ployz.app".to_owned(),
                3000,
                login,
            )
        };
        let new = |login| ("new.example.com".to_owned(), 3000, login);
        let mut other = running_with_ports(
            json!([{"mode": "ingress_login", "hostname": "moved.example.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https", "login": {"open": ["/healthz"]}}]),
        );
        other.name = ServiceName::parse("other").unwrap();
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        patch.put_new(other);
        let held = super::super::domain::held(&ployz_core::patch::Base::default(), &patch);
        for (source, wanted) in [
            (
                r#"domain("admin.example.com")"#,
                vec![admin(3000, login(&[])), app(None)],
            ),
            (
                r#"domain("admin.example.com", { port: 4000 })"#,
                vec![admin(4000, login(&[])), app(None)],
            ),
            (
                r#"domain("admin.example.com", { login: false })"#,
                vec![admin(3000, None), app(None)],
            ),
            (
                r#"domain("admin.example.com", { login: { open: ["/healthz"] } })"#,
                vec![admin(3000, login(&["/healthz"])), app(None)],
            ),
            (
                r#"domain("new.example.com", { login: true })"#,
                vec![admin(3000, login(&[])), app(None), new(login(&[]))],
            ),
            // A new domain that says nothing of a login takes its Service's, as `ployz domain
            // add` gives it, wherever the file states that one.
            (
                r#"domain("new.example.com")"#,
                vec![admin(3000, login(&[])), app(None), new(login(&[]))],
            ),
            (
                r#"domain("new.example.com", { login: false })"#,
                vec![admin(3000, login(&[])), app(None), new(None)],
            ),
            (
                r#"domain("new.example.com"), domain("admin.example.com", { login: false })"#,
                vec![admin(3000, None), app(None), new(None)],
            ),
            // A hostname another Service has behind a login keeps that login.
            (
                r#"domain("moved.example.com")"#,
                vec![
                    admin(3000, login(&[])),
                    app(None),
                    ("moved.example.com".to_owned(), 3000, login(&["/healthz"])),
                ],
            ),
            (
                r#"domain.generated({ login: { open: ["/healthz"] } })"#,
                vec![admin(3000, login(&[])), app(login(&["/healthz"]))],
            ),
            // One the file names keeps the login it states, though its first label reads as a
            // generated one.
            (
                r#"domain.generated({ login: { open: ["/healthz"] } }), domain("web-production-shop.example.com", { login: true })"#,
                vec![
                    admin(3000, login(&[])),
                    app(login(&["/healthz"])),
                    (
                        "web-production-shop.example.com".to_owned(),
                        3000,
                        login(&[]),
                    ),
                ],
            ),
            // A domain that says nothing of a login takes the generated domain's.
            (
                r#"domain.generated({ login: true }), domain("new.example.com")"#,
                vec![admin(3000, login(&[])), app(login(&[])), new(login(&[]))],
            ),
        ] {
            let project = declared_project(&format!(
                r#"{{ services: [service("web", {{ image: "nginx", domains: [{source}] }})] }}"#
            ));
            let service = project.services.first().unwrap();
            let (made, _) = ports(&spec, service, "web-production-shop", &held).unwrap();
            assert_eq!(logins(&made), wanted, "{source}");
            let again = running_with_ports(serde_json::to_value(&made).unwrap());
            let (again, _) = ports(&again, service, "web-production-shop", &held).unwrap();
            assert_eq!(again, made, "{source} applied twice");
        }
    }

    #[test]
    fn apply_refuses_to_undo_a_domain_or_mount_only_staged() {
        use ployz_core::patch::Change;
        let id = ployz_core::ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap();
        let name = ServiceName::parse("web").unwrap();
        let domain = |host: &str| {
            super::super::domain::new_domain(
                IngressHost::parse(host).unwrap(),
                NonZeroU16::new(80).unwrap(),
                None,
            )
        };
        let mount = |target: &str| ConfigMount {
            config_name: "app.conf".into(),
            target: Some(ContainerPath::parse(target).unwrap()),
            uid: None,
            gid: None,
            mode: None,
        };
        let mut staged = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        // `ployz domain add web shop.example.com` and `ployz config mount web app.conf /b`.
        staged.stage(
            id,
            name.clone(),
            Edit::Ports(Change {
                from: Vec::new(),
                to: vec![domain("shop.example.com")],
            }),
        );
        staged.stage(
            id,
            name.clone(),
            Edit::ConfigMounts(Change {
                from: vec![mount("/a")],
                to: vec![mount("/a"), mount("/b")],
            }),
        );
        let ports = |to| {
            Edit::Ports(Change {
                from: Vec::new(),
                to,
            })
        };
        let mounts = |to| {
            Edit::ConfigMounts(Change {
                from: vec![mount("/a")],
                to,
            })
        };
        for (planned, undoes) in [
            (
                ports(vec![domain("api.example.com")]),
                Some("shop.example.com"),
            ),
            (
                ports(vec![domain("shop.example.com"), domain("api.example.com")]),
                None,
            ),
            // The file asks a login of a domain staged without one.
            (
                ports(vec![super::super::domain::new_domain(
                    IngressHost::parse("shop.example.com").unwrap(),
                    NonZeroU16::new(80).unwrap(),
                    ServiceRouteLogin::default().lowered().ok(),
                )]),
                Some("shop.example.com"),
            ),
            (
                mounts(vec![mount("/a"), mount("/c")]),
                Some("mount of app.conf"),
            ),
            (mounts(vec![mount("/a"), mount("/b"), mount("/c")]), None),
        ] {
            match (keeps_staged(&staged, &id, &name, &planned), undoes) {
                (Ok(()), None) => {}
                (Err(error), Some(named)) => assert!(error.to_string().contains(named), "{error}"),
                (result, _) => panic!("{planned:?}: {result:?}"),
            }
        }
        // `ployz domain set shop.example.com --login off` on a gated domain that runs; a file
        // that matches what runs plans no port change, so only the staged change would ship.
        let gated = super::super::domain::new_domain(
            IngressHost::parse("shop.example.com").unwrap(),
            NonZeroU16::new(80).unwrap(),
            ServiceRouteLogin::default().lowered().ok(),
        );
        let mut staged = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        staged.stage(
            id,
            name,
            Edit::Ports(Change {
                from: vec![gated],
                to: vec![domain("shop.example.com")],
            }),
        );
        let planned = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        for (web, api, refused) in [
            (r#"domain("shop.example.com", { login: true })"#, "", true),
            ("", r#"domain("shop.example.com", { login: true })"#, true),
            (r#"domain("shop.example.com", { port: 80 })"#, "", false),
            (r#"domain("shop.example.com")"#, "", false),
            (r#"domain("api.example.com", { login: true })"#, "", false),
        ] {
            let file = declared_project(&format!(
                r#"{{ services: [service("web", {{ image: "nginx", domains: [{web}] }}), service("api", {{ image: "nginx", domains: [{api}] }})] }}"#
            ));
            let service = file.services.first().unwrap();
            let label = "web-production-shop";
            let result = keeps_stated(&staged, &planned, &file.services, service, label);
            assert_eq!(
                result.is_err(),
                refused,
                "web [{web}], api [{api}]: {result:?}"
            );
        }
    }

    #[test]
    fn declared_files_land_as_a_staged_edit_does_whatever_order_ployz_ts_gives() {
        let mut spec = running_with_ports(json!([]));
        let held = ConfigSpec {
            name: "site/b.conf".into(),
            content: b"b".to_vec(),
        };
        let mine = ConfigSpec {
            name: "mine.conf".into(),
            content: b"m".to_vec(),
        };
        spec.set_config_graph(ServiceConfigGraph::parse(vec![held, mine], Vec::new()).unwrap())
            .unwrap();
        let shop = declared_project(
            r#"{ services: [service("web", { image: "nginx" })], configs: [config("site", { files: { "b.conf": "b2", "a.conf": "a" }, mounts: [{ service: "web", path: "/etc/site" }] })] }"#,
        );
        let (configs, mounts) = files_of(&shop, &ServiceName::parse("web").unwrap()).unwrap();
        let mut to = spec.clone();
        let kept = declare_files(&mut to, &configs, &mounts).unwrap();
        assert_eq!(kept, ["mine.conf"]);
        assert!(ployz_core::patch::edits_between(&spec, &to).is_ok());

        let empty = running_with_ports(json!([]));
        let mut to = empty.clone();
        declare_files(&mut to, &configs, &mounts).unwrap();
        assert!(ployz_core::patch::edits_between(&empty, &to).is_ok());
    }

    #[test]
    fn a_config_lands_on_each_service_it_mounts_as_ployz_always_named_it() {
        let shop = declared_project(
            r#"{ services: [service("web", { image: "nginx" })], configs: [config("nginx", { files: { "site.conf": "listen 80;" }, mounts: [{ service: "web", path: "/etc/nginx/conf.d/" }] })] }"#,
        );
        let (configs, mounts) = files_of(&shop, &ServiceName::parse("web").unwrap()).unwrap();
        assert_eq!(configs[0].name, "nginx/site.conf");
        assert_eq!(configs[0].content, b"listen 80;");
        assert_eq!(
            mounts[0].target.as_ref().unwrap().to_string(),
            "/etc/nginx/conf.d/site.conf"
        );
        assert_eq!(
            (mounts[0].uid, mounts[0].gid, mounts[0].mode),
            (Some(0), Some(0), Some(0o444))
        );

        let reads_a_variable = evaluated(
            r#"import { project, service, config } from "ployz";
export default project("shop", { services: [service("web", { image: "nginx" })], configs: [config("app", { files: { "app.env": "KEY=${{ web.KEY }}" }, mounts: [{ service: "web", path: "/etc" }] })] });"#,
        );
        let error = project(&reads_a_variable).unwrap_err().to_string();
        assert!(error.contains("app.env"), "{error}");
    }
}
