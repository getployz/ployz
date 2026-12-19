//! `ployz plan` and `ployz apply`: the changes that make an Environment run what
//! `ployz.ts` declares, shown against what its Servers run, or staged for `ployz deploy`.
//!
//! The CLI applies a Service's image, start command, replicas and variables, and removes a
//! Service `ployz.ts` no longer declares. It refuses what it can't apply yet without Ployz
//! Cloud, naming it: builds from a repository, domains, healthchecks, generated or
//! elsewhere values, Volumes and Configs. A Sealed variable set with `ployz set --secret`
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
}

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
            false => {
                let draft = serde_json::from_value(json!({
                    "name": service.name,
                    "mode": {"mode": "replicated", "replicas": 1},
                    "container": {"image": service.image, "pull_policy": "missing", "restart": {"name": "unless-stopped"}},
                }))
                .expect("a minimal Service spec");
                Named::Draft(draft)
            }
        };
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
        if let Named::Running { specs, .. } = &named {
            let undeclared: BTreeSet<&String> = (specs.iter())
                .flat_map(|spec| spec.container.environment.iter())
                .filter(|(key, value)| !value.is_sealed() && !service.env.contains_key(*key))
                .map(|(key, _)| key)
                .collect();
            for key in undeclared {
                settings.push((Setting::Var(key.clone()), Typed::Unset));
            }
        }
        for (setting, typed) in settings {
            // A draft takes each edit on top of the last.
            let named = match &named {
                Named::Draft(_) => (patch.new_services().iter())
                    .find(|draft| draft.name == service.name)
                    .cloned()
                    .map_or_else(|| named.clone(), |draft| Named::Draft(Box::new(draft))),
                running @ Named::Running { .. } => running.clone(),
            };
            authoring.stage(&mut patch, named, &setting, typed)?;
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
        ("healthcheck", "a healthcheck"),
        ("domains", "domains"),
        ("public", "a generated domain"),
        ("preDeployCommand", "a pre-deploy command"),
        ("cpuLimit", "a CPU limit"),
        ("memLimit", "a memory limit"),
        ("after", "an order after other Services"),
        ("stopGracePeriod", "a stop grace period"),
        ("stopSignal", "a stop signal"),
        ("restartPolicy", "a restart policy"),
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
    let replicas = match &declared["replicas"] {
        Value::Null => None,
        Value::Number(count) => Some(count.to_string()),
        Value::String(global) if global == "global" => Some(global.clone()),
        Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            return Err(unsupported(&format!("replicas by region on {name}")));
        }
    };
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
  service("web", { image: "nginx:1.29-alpine", start: "nginx -g 'daemon off;'", replicas: 2, env: { LOG_LEVEL: "info" } }),
] });"#,
        );
        assert_eq!(
            project(&shop).unwrap().services,
            [Declared {
                name: ServiceName::parse("web").unwrap(),
                image: "nginx:1.29-alpine".into(),
                start: Some("nginx -g 'daemon off;'".into()),
                replicas: Some("2".into()),
                env: BTreeMap::from([("LOG_LEVEL".into(), "info".into())]),
            }]
        );
        for (refused, named) in [
            (r#"service("web", { repo: "acme/web" })"#, "repository"),
            (
                r#"service("web", { image: "x", healthcheck: { command: "true" } })"#,
                "healthcheck",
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
                "import {{ project, service, secret }} from \"ployz\";\nexport default project(\"shop\", {{ services: [{refused}] }});"
            );
            let error = project(&evaluated(&source)).unwrap_err().to_string();
            assert!(error.contains(named), "{refused}: {error}");
        }
    }
}
