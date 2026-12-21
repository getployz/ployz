//! `ployz plan` and `ployz apply`: the changes that make an Environment run what
//! `ployz.ts` declares, shown against what its Servers run, or staged for `ployz deploy`.
//!
//! The CLI applies a Service's image, start command, replicas (by region too), variables,
//! healthcheck, limits, pre-deploy command, restart policy and stop settings, and removes a
//! Service `ployz.ts` no longer declares. It refuses what it can't apply yet, naming it:
//! builds from a repository, templates, domains, an order after other Services, generated
//! or elsewhere values, Volumes and Configs. A Sealed variable set with `ployz set --secret`
//! stays, since `ployz.ts` holds no secret.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::patch::{Patch, ServiceChange, overlay};
use ployz_core::{EnvValue, EnvironmentName, Hint, ProjectName, RpcErrorCode, ServiceName};
use ployz_project::{EvalError, Evaluation, Modules};
use serde_json::{Value, json};

use super::authoring::{Authoring, Named, Typed};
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
}

pub(super) fn plan(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["detailed-exit-code", "out"])?;
    let (project, environment) = read(root)?;
    runtime()?.block_on(async {
        let authoring = Authoring::open_at(root, &project.name, &environment).await?;
        let patch = changes(&authoring, &project)?;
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
        let planned = changes(&authoring, &project)?;
        let namespace = &authoring.namespace;
        authoring
            .staging
            .update(namespace, |patch| {
                for (id, change) in planned.services() {
                    match change {
                        ServiceChange::Edit { name, edits } => {
                            for edit in edits {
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
fn changes(authoring: &Authoring, project: &Project) -> Result<Patch, Error> {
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
    for (key, what) in [
        ("volumes", "Volumes"),
        ("configs", "Configs"),
        ("inputs", "values set elsewhere"),
    ] {
        if declared[key]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            return Err(unsupported(what));
        }
    }
    let services = (declared["services"].as_array().into_iter().flatten())
        .map(service)
        .collect::<Result<_, _>>()?;
    Ok(Project { name, services })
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
        ("domains", "domains"),
        ("public", "a generated domain"),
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
    Ok(Declared {
        name,
        image,
        start,
        replicas,
        env,
        settings,
    })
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
                r#"service("web", { image: "x", domains: [domain("shop.example.com")] })"#,
                "domains",
            ),
            (
                r#"service("web", { image: "x", env: { KEY: secret.generate(32) } })"#,
                "web.env.KEY",
            ),
            (
                r#"service("web", { image: "x", env: { KEY: secret.elsewhere() } })"#,
                "elsewhere",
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
}
