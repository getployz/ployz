//! `ployz plan` and `ployz apply`: the changes that make an Environment run what
//! `ployz.ts` declares, shown against what its Servers run, or staged for `ployz deploy`.
//!
//! The CLI applies a Service's image, start command, replicas (by region too), variables,
//! healthcheck, limits, pre-deploy command, restart policy, stop settings, domains and
//! config files, and removes a Service `ployz.ts` no longer declares. It refuses what it
//! can't apply yet, naming it: builds from a repository, templates, an order after other
//! Services, a Ployz login on a generated domain, generated or elsewhere values, and
//! Volumes. A generated domain only Ployz Cloud makes, so `domain.generated()` keeps the
//! one the Service has. A Sealed variable set with `ployz set --secret` stays, since `ployz.ts`
//! holds no secret.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::patch::{Edit, Patch, ServiceChange, overlay};
use ployz_core::{
    ConfigMount, ConfigSpec, ContainerPath, EnvValue, EnvironmentName, Hint, IngressHost,
    PortPublication, ProjectName, RequestedServiceSpec, RpcErrorCode, ServiceConfigGraph,
    ServiceName,
};
use ployz_project::{EvalError, Evaluation, Modules};
use serde_json::{Value, json};

use super::authoring::{Authoring, Named, Typed};
use super::domain::LoginAsk;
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
    /// Its own domains, each with the port it reaches when `ployz.ts` gives one, and the
    /// Ployz login it asks for.
    domains: Vec<(IngressHost, Option<NonZeroU16>, LoginAsk)>,
    /// `Some` when it declares a generated domain, with that domain's port when given.
    generated: Option<Option<NonZeroU16>>,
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
        let patch = changes(&authoring, &project, &environment)?;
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
        let planned = changes(&authoring, &project, &environment)?;
        let namespace = &authoring.namespace;
        authoring
            .staging
            .update(namespace, |patch| {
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

/// The Patch that takes the Servers from what they run in the Environment to `project`.
fn changes(
    authoring: &Authoring,
    project: &Project,
    environment: &EnvironmentName,
) -> Result<Patch, Error> {
    let base = authoring.base();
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
            let (ports, domains) = ports(spec, service, &label)?;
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
                PortPublication::Ingress {
                    hostname,
                    login: Some(_),
                    ..
                } => format!("Ployz login on {hostname}"),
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

/// `spec`'s ports with the domains `service` declares: a declared domain is added, or takes
/// the port and Ployz login `ployz.ts` gives, and a generated domain must already be there.
/// A domain that says no login keeps the one it has; a new one takes the generated
/// domain's, as `ployz.ts` reads. A domain the file doesn't name stays, returned so the
/// caller can say so.
fn ports(
    spec: &RequestedServiceSpec,
    service: &Declared,
    label: &str,
) -> Result<(Vec<PortPublication>, Vec<IngressHost>), Error> {
    let name = &service.name;
    let mut ports = spec.ports.clone();
    let ingress = |port: &PortPublication| match port {
        PortPublication::Ingress { hostname, .. } => Some(hostname.clone()),
        PortPublication::Host { .. } => None,
    };
    let mut wanted: Vec<(IngressHost, Option<NonZeroU16>, LoginAsk)> = service.domains.clone();
    if let Some(port) = service.generated {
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
        wanted.extend((generated.into_iter()).map(|host| (host, port, LoginAsk::Unsaid)));
    }
    // The login a declared domain that names none takes: the generated domain's.
    let generated_login = service.generated.and_then(|_| {
        spec.ports.iter().find_map(|port| match port {
            PortPublication::Ingress {
                hostname,
                login: Some(login),
                ..
            } if is_generated(hostname, label) => Some(login.clone()),
            PortPublication::Ingress { .. } | PortPublication::Host { .. } => None,
        })
    });
    let fallback = default_port(spec);
    for (host, port, asked) in &wanted {
        let mut held = false;
        for publication in &mut ports {
            if let PortPublication::Ingress {
                hostname,
                container_port,
                login,
                ..
            } = publication
                && hostname == host
            {
                held = true;
                if let Some(port) = port {
                    *container_port = *port;
                }
                *login = asked.kept(login.as_ref());
            }
        }
        if !held {
            let login = asked.added(generated_login.clone());
            ports.push(super::domain::new_domain(
                host.clone(),
                port.unwrap_or(fallback),
                login,
            ));
        }
    }
    let kept = (spec.ports.iter())
        .filter_map(ingress)
        .filter(|held| !wanted.iter().any(|(host, ..)| host == held))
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
    let mut domains = Vec::new();
    for domain in declared["domains"].as_array().into_iter().flatten() {
        let typed = domain["hostname"].as_str().unwrap_or_default();
        let host = IngressHost::parse(typed).map_err(|_| {
            Error::usage(format!(
                "{FILE} gives {name} the domain `{typed}`, which isn't a lowercase hostname."
            ))
        })?;
        let login = login_of(&domain["login"], &name, &host)?;
        domains.push((host, port_of(&domain["port"], &name)?, login));
    }
    let generated = match &declared["public"] {
        Value::Null => None,
        public @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => {
            if gates(&public["login"]) {
                return Err(unsupported(&format!(
                    "a Ployz login on {name}'s generated domain"
                )));
            }
            Some(port_of(&public["port"], &name)?)
        }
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

/// Whether a domain's `login` asks for a Ployz login: anything but none or `false`.
fn gates(login: &Value) -> bool {
    !matches!(login, Value::Null | Value::Bool(false))
}

/// The Ployz login a domain's `login` asks for: `true` on every path, or the paths and
/// header it gives.
fn login_of(login: &Value, name: &ServiceName, host: &IngressHost) -> Result<LoginAsk, Error> {
    let said = || format!("{FILE} gives {name}'s {host} a Ployz login Ployz can't ask for.");
    let asked = match login {
        Value::Null => return Ok(LoginAsk::Unsaid),
        Value::Bool(false) => return Ok(LoginAsk::Off),
        Value::Bool(true) => ployz_core::config::ServiceRouteLogin::default(),
        asked @ (Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_)) => {
            serde_json::from_value(asked.clone())
                .map_err(|error| Error::caused(RpcErrorCode::InvalidArgument, said(), error))?
        }
    };
    LoginAsk::on(&asked)
        .map_err(|error| Error::caused(RpcErrorCode::InvalidArgument, said(), error))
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
                r#"service("web", { image: "x", domains: [domain.generated({ login: true })] })"#,
                "login on web's generated domain",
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

        let (made, kept) = ports(&spec, shop, &label).unwrap();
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

        let (made, kept) = ports(&spec, bare, &label).unwrap();
        assert_eq!(made, spec.ports);
        assert_eq!(kept.len(), 2);

        let none_yet = running_with_ports(json!([old]));
        let error = ports(&none_yet, shop, &label).unwrap_err().to_string();
        assert!(error.contains("generated domain"), "{error}");
    }

    #[test]
    fn a_declared_login_lowers_to_ingress_login_and_an_unsaid_one_keeps_what_runs() {
        let gate = |host: &str, port: u16, login: serde_json::Value| json!({"mode": "ingress_login", "hostname": host, "load_balancer_port": 443, "container_port": port, "http_protocol": "https", "login": login});
        let open = |host: &str, port: u16| json!({"mode": "ingress", "hostname": host, "load_balancer_port": 443, "container_port": port, "http_protocol": "https"});
        let generated = "web-production-shop.acme-x7q2.ployz.app";
        let spec = running_with_ports(json!([
            gate("admin.example.com", 3000, json!({"open": ["/webhook/*"]})),
            open("app.example.com", 3000),
        ]));
        let behind_generated = running_with_ports(json!([gate(generated, 3000, json!({}))]));
        let label = "web-production-shop";
        for (runs, source, made) in [
            (
                &spec,
                r#"domain("admin.example.com"), domain("app.example.com")"#,
                json!([
                    gate("admin.example.com", 3000, json!({"open": ["/webhook/*"]})),
                    open("app.example.com", 3000)
                ]),
            ),
            (
                &spec,
                r#"domain("admin.example.com", { port: 4000 }), domain("app.example.com", { login: true })"#,
                json!([
                    gate("admin.example.com", 4000, json!({"open": ["/webhook/*"]})),
                    gate("app.example.com", 3000, json!({}))
                ]),
            ),
            (
                &spec,
                r#"domain("admin.example.com", { login: false }), domain("app.example.com", { login: { only: ["/admin/*"], userHeader: "X-User" } })"#,
                json!([
                    open("admin.example.com", 3000),
                    gate(
                        "app.example.com",
                        3000,
                        json!({"only": ["/admin/*"], "user_header": "X-User"})
                    )
                ]),
            ),
            (
                &spec,
                r#"domain("new.example.com", { login: true })"#,
                json!([
                    gate("admin.example.com", 3000, json!({"open": ["/webhook/*"]})),
                    open("app.example.com", 3000),
                    gate("new.example.com", 3000, json!({}))
                ]),
            ),
            (
                &behind_generated,
                r#"domain.generated(), domain("new.example.com")"#,
                json!([
                    gate(generated, 3000, json!({})),
                    gate("new.example.com", 3000, json!({}))
                ]),
            ),
        ] {
            let project = declared_project(&format!(
                r#"{{ services: [service("web", {{ image: "nginx", domains: [{source}] }})] }}"#
            ));
            let service = project.services.first().unwrap();
            let (ports, _) = ports(runs, service, label).unwrap();
            assert_eq!(serde_json::to_value(&ports).unwrap(), made, "{source}");
        }
        let both = project(&evaluated(
            r#"import { project, service, domain } from "ployz";
export default project("shop", { services: [service("web", { image: "nginx", domains: [domain("app.example.com", { login: { open: ["/a"], only: ["/b"] } })] })] });"#,
        ))
        .unwrap_err();
        assert_eq!(both.report().code, RpcErrorCode::InvalidArgument);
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
        let gated = |host: &str| {
            super::super::domain::new_domain(
                IngressHost::parse(host).unwrap(),
                NonZeroU16::new(80).unwrap(),
                Some(ployz_core::IngressLogin::new(Vec::new(), Vec::new(), None).unwrap()),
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
        // `ployz domain add web shop.example.com`, `ployz domain set admin.example.com
        // --login` and `ployz config mount web app.conf /b`.
        staged.stage(
            id,
            name.clone(),
            Edit::Ports(Change {
                from: vec![domain("admin.example.com")],
                to: vec![gated("admin.example.com"), domain("shop.example.com")],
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
                from: vec![domain("admin.example.com")],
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
                ports(vec![gated("admin.example.com"), domain("api.example.com")]),
                Some("domain shop.example.com"),
            ),
            (
                ports(vec![
                    domain("admin.example.com"),
                    domain("shop.example.com"),
                    domain("api.example.com"),
                ]),
                Some("Ployz login on admin.example.com"),
            ),
            (
                ports(vec![
                    gated("admin.example.com"),
                    domain("shop.example.com"),
                    domain("api.example.com"),
                ]),
                None,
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
    #[expect(clippy::indexing_slicing, reason = "fixture assertions")]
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
