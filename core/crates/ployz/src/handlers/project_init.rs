use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_core::config::{ReviewLifecycleKind, VolumeKind};
use ployz_project::Modules;
use ployz_store::{
    ConfigItemQuery, ConfigRef, ConfigsQuery, EnvironmentQuery, EnvironmentRef, ProjectChangeKind,
    ProjectNode, ProjectPlanView, VolumeListing, VolumesQuery,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Error, leaf_matches};
use super::{project_file, store};
use crate::cli::switch;
use crate::ui::{self, Next};

const FILE: &str = "ployz.ts";
const TYPES: &str = ".ployz";
const TSCONFIG: &str = "tsconfig.json";

const RESERVED_NAMES: &[&str] = &[
    "config",
    "project",
    "secret",
    "service",
    "volume",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

struct SettingOption {
    setting: &'static str,
    option: &'static str,
}

const fn option(setting: &'static str, option: &'static str) -> SettingOption {
    SettingOption { setting, option }
}

const SOURCE_OPTIONS: &[SettingOption] = &[
    option("image", "image"),
    option("repository", "repo"),
    option("branch", "branch"),
    option("rootDir", "root"),
];

const BUILD_OPTIONS: &[SettingOption] = &[
    option("buildMethod", "method"),
    option("dockerfilePath", "dockerfile"),
    option("buildCommand", "command"),
];

const RUN_OPTIONS: &[SettingOption] = &[
    option("startCommand", "start"),
    option("replaceEntrypoint", "replaceEntrypoint"),
    option("preDeployCommand", "preDeploy"),
    option("preDeployTimeout", "preDeployTimeout"),
    option("healthcheck", "healthcheck"),
    option("replicas", "replicas"),
    option("stopGracePeriod", "stopGracePeriod"),
    option("stopSignal", "stopSignal"),
    option("restartPolicy", "restartPolicy"),
    option("cpuLimit", "cpu"),
    option("memLimit", "memory"),
    option("after", "after"),
];

const GB: u64 = 1_000_000_000;

pub(super) fn init_command(command: Command) -> Command {
    store::scoped(command.about("Write ployz.ts from an Environment as it stands"))
        .arg(switch("types", None).help("Only refresh the editor types in .ployz/"))
}

#[derive(Serialize)]
struct Written {
    files: Vec<String>,
}

pub(super) fn init(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let here = std::env::current_dir()?;
    if matches.get_flag("types") {
        let files = types(&here)?;
        let shown = Written { files };
        return out
            .reply(&shown, || {
                ui::stream(format_args!("Wrote {}.", shown.files.join(", ")));
            })
            .map_err(Into::into);
    }
    let file = here.join(FILE);
    if file.exists() {
        return Err(
            Error::conflict(format!("{FILE} is already here. Nothing written."))
                .hint(ployz_core::Hint::Next("ployz plan".to_owned())),
        );
    }
    let store = store::store(root)?;
    let view = store.read(&EnvironmentQuery {
        environment: store::environment(matches)?,
        path: None,
        all: false,
    })?;
    let environment = EnvironmentRef {
        project: Some(view.environment.project.clone()),
        environment: Some(view.environment.name.clone()),
    };
    let volumes = store
        .read(&VolumesQuery {
            environment: environment.clone(),
        })?
        .volumes
        .into_iter()
        .filter(|listing| listing.change != Some(ReviewLifecycleKind::Delete))
        .map(|listing| volume(&listing))
        .collect::<Vec<_>>();
    let mut configs = Vec::new();
    for listing in store
        .read(&ConfigsQuery {
            environment: environment.clone(),
        })?
        .configs
    {
        if listing.change == Some(ReviewLifecycleKind::Delete) {
            continue;
        }
        let item = store.read(&ConfigItemQuery {
            environment: environment.clone(),
            config: ConfigRef::Id(listing.config.id.clone()),
        })?;
        configs.push(Config {
            name: listing.config.name.to_string(),
            files: item
                .contents
                .into_iter()
                .map(|(name, text)| (name.to_string(), text))
                .collect(),
            mounts: listing
                .mounts
                .into_iter()
                .map(|mount| (mount.service.to_string(), mount.dir))
                .collect(),
        });
    }
    let rows = view
        .settings
        .iter()
        .map(|row| (row.path.to_string(), row.value.clone()));
    let source = written(view.environment.project.as_str(), rows, &volumes, &configs);
    let modules = Modules::unwritten(&here, Path::new(FILE), source.clone()).map_err(|err| {
        Error::caused(
            RpcErrorCode::Internal,
            "The written ployz.ts didn't parse",
            err,
        )
    })?;
    let plan = project_file::plan_unwritten(&store, &view.environment, modules)?;
    if !plan.is_empty() {
        return Err(unwritable(&plan));
    }
    let mut files = types(&here)?;
    write(&file, &source)?;
    files.push(FILE.to_owned());
    let tsconfig = here.join(TSCONFIG);
    if !tsconfig.exists() {
        write(&tsconfig, &tsconfig_json())?;
        files.push(TSCONFIG.to_owned());
    }
    let shown = Written { files };
    let next = Some(store::next(matches, &["plan"]));
    let followed = Next::new(&shown, next);
    out.reply(&followed, || {
        ui::stream(format_args!("Wrote {}.", shown.files.join(", ")));
        followed.say();
    })
    .map_err(Into::into)
}

fn volume(listing: &VolumeListing) -> Volume {
    let size_gb = match listing.volume.storage {
        VolumeKind::Provisioned { maximum_bytes }
            if listing.volume.storage != VolumeKind::provisioned_default()
                && maximum_bytes.get() % GB == 0 =>
        {
            Some(maximum_bytes.get() / GB)
        }
        VolumeKind::Provisioned { .. } | VolumeKind::Docker {} => None,
    };
    Volume {
        name: listing.volume.name.to_string(),
        size_gb,
        shared_writes: listing.volume.shared_writes,
        mounts: listing
            .mounts
            .iter()
            .map(|mount| (mount.service.to_string(), mount.path.clone()))
            .collect(),
    }
}

fn unwritable(plan: &ProjectPlanView) -> Error {
    let mut rows: Vec<(&str, String, Vec<String>)> = plan
        .changes
        .iter()
        .map(|change| {
            let node = match change.node {
                ProjectNode::Service => "Service",
                ProjectNode::Volume => "Volume",
                ProjectNode::Config => "Config",
            };
            let fields = match change.kind {
                ProjectChangeKind::Create => vec!["created".to_owned()],
                ProjectChangeKind::Remove => vec!["removed".to_owned()],
                ProjectChangeKind::Change => change
                    .fields
                    .iter()
                    .map(|field| field.field.clone())
                    .collect(),
            };
            (node, change.name.clone(), fields)
        })
        .collect();
    rows.extend(plan.post_batch_domains.iter().map(|domain| {
        (
            "Service",
            domain.service.to_string(),
            vec!["domain".to_owned()],
        )
    }));
    let shown = rows
        .iter()
        .map(|(node, name, fields)| format!("{node} {name} ({})", fields.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    let details = rows
        .iter()
        .map(|(node, name, fields)| json!({ "node": node, "name": name, "fields": fields }))
        .collect::<Vec<_>>();
    Error::detailed(
        RpcErrorCode::Conflict,
        format!(
            "{FILE} can't describe {} yet: planning it would change {shown}. Nothing written.",
            plan.environment.name
        ),
        json!({ "changes": details }),
    )
}

fn types(here: &Path) -> Result<Vec<String>, Error> {
    let dir = here.join(TYPES);
    std::fs::create_dir_all(&dir)?;
    let mut files = Vec::new();
    let declarations = crate::sdk::template_spec_declarations();
    for (name, text) in [
        ("ployz.ts", ployz_project::DSL_SOURCE),
        ("template-spec.d.ts", declarations.as_str()),
    ] {
        write(&dir.join(name), text)?;
        files.push(format!("{TYPES}/{name}"));
    }
    Ok(files)
}

fn write(path: &PathBuf, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(|err| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("Can't write {}", path.display()),
            err,
        )
    })
}

fn tsconfig_json() -> String {
    let config = json!({
        "compilerOptions": {
            "strict": true,
            "noEmit": true,
            "module": "esnext",
            "moduleResolution": "bundler",
            "target": "es2022",
            "allowImportingTsExtensions": true,
            "paths": { "ployz": [format!("./{TYPES}/{FILE}")] },
        },
        "include": [FILE],
    });
    format!("{config:#}\n")
}

struct Volume {
    name: String,
    size_gb: Option<u64>,
    shared_writes: bool,
    mounts: Vec<(String, String)>,
}

struct Config {
    name: String,
    files: BTreeMap<String, String>,
    mounts: Vec<(String, String)>,
}

#[derive(Default)]
struct Declared {
    settings: BTreeMap<String, Value>,
    env: BTreeMap<String, Variable>,
}

#[derive(Default)]
struct Variable {
    plain: Option<String>,
    exported: bool,
}

fn written(
    project: &str,
    rows: impl IntoIterator<Item = (String, Value)>,
    volumes: &[Volume],
    configs: &[Config],
) -> String {
    let mut services: BTreeMap<String, Declared> = BTreeMap::new();
    for (path, value) in rows {
        if value.is_null() {
            continue;
        }
        let mut parts = path.splitn(3, '.');
        let (Some(service), Some(setting)) = (parts.next(), parts.next()) else {
            continue;
        };
        let rest = parts.next();
        let declared = services.entry(service.to_owned()).or_default();
        match (setting, rest, value) {
            ("env", Some(rest), value) => match rest.split_once('.') {
                Some((key, "exported")) => {
                    declared.env.entry(key.to_owned()).or_default().exported =
                        value == Value::Bool(true);
                }
                Some(_) => {}
                None => {
                    declared.env.entry(rest.to_owned()).or_default().plain = match value {
                        Value::String(text) => Some(text),
                        Value::Null
                        | Value::Bool(_)
                        | Value::Number(_)
                        | Value::Array(_)
                        | Value::Object(_) => None,
                    };
                }
            },
            (setting, None, value) => {
                declared.settings.insert(setting.to_owned(), value);
            }
            _ => {}
        }
    }
    services.retain(|_, declared| {
        declared.settings.contains_key("image") || declared.settings.contains_key("repository")
    });
    let declared = |service: &str| services.contains_key(service);

    let mut imports = vec!["project"];
    if services.values().any(|service| {
        service
            .env
            .values()
            .any(|variable| variable.plain.is_none())
    }) {
        imports.push("secret");
    }
    imports.push("service");
    if !volumes.is_empty() {
        imports.push("volume");
    }
    if !configs.is_empty() {
        imports.insert(0, "config");
    }
    let mut file = format!("import {{ {} }} from \"ployz\";\n\n", imports.join(", "));
    for (name, service) in &services {
        let _ = writeln!(file, "const {} = service({}, {{", ident(name), quoted(name));
        for known in SOURCE_OPTIONS {
            if let Some(value) = service.settings.get(known.setting) {
                let _ = writeln!(file, "  {}: {value},", known.option);
            }
        }
        let build = BUILD_OPTIONS
            .iter()
            .filter_map(|known| {
                let value = service.settings.get(known.setting)?;
                Some(format!("{}: {value}", known.option))
            })
            .collect::<Vec<_>>();
        if !build.is_empty() {
            let _ = writeln!(file, "  build: {{ {} }},", build.join(", "));
        }
        for known in RUN_OPTIONS {
            let Some(value) = service.settings.get(known.setting) else {
                continue;
            };
            let value = match (known.setting, value) {
                ("after", Value::Array(after)) => Value::Array(
                    after
                        .iter()
                        .filter(|name| name.as_str().is_some_and(declared))
                        .cloned()
                        .collect(),
                ),
                (_, value) => value.clone(),
            };
            let _ = writeln!(file, "  {}: {value},", known.option);
        }
        if !service.env.is_empty() {
            file.push_str("  env: {\n");
            for (key, variable) in &service.env {
                let value = variable
                    .plain
                    .as_ref()
                    .map_or_else(|| "secret.elsewhere()".to_owned(), |text| quoted(text));
                let value = if variable.exported {
                    format!("{{ value: {value}, exported: true }}")
                } else {
                    value
                };
                let _ = writeln!(file, "    {}: {value},", key_name(key));
            }
            file.push_str("  },\n");
        }
        file.push_str("});\n\n");
    }
    let names: Vec<String> = services.keys().map(|name| ident(name)).collect();
    let _ = write!(
        file,
        "export default project({}, {{\n  services: [{}],\n",
        quoted(project),
        names.join(", ")
    );
    if !volumes.is_empty() {
        file.push_str("  volumes: [\n");
        for volume in volumes {
            let mut options = Vec::new();
            if let Some(size) = volume.size_gb {
                options.push(format!("sizeGb: {size}"));
            }
            if volume.shared_writes {
                options.push("sharedWrites: true".to_owned());
            }
            if let Some(mounts) = mounted(&volume.mounts, declared) {
                options.push(format!("mounts: {mounts}"));
            }
            if options.is_empty() {
                let _ = writeln!(file, "    volume({}),", quoted(&volume.name));
            } else {
                let _ = writeln!(
                    file,
                    "    volume({}, {{ {} }}),",
                    quoted(&volume.name),
                    options.join(", ")
                );
            }
        }
        file.push_str("  ],\n");
    }
    if !configs.is_empty() {
        file.push_str("  configs: [\n");
        for config in configs {
            let _ = writeln!(file, "    config({}, {{", quoted(&config.name));
            file.push_str("      files: {\n");
            for (name, text) in &config.files {
                let _ = writeln!(file, "        {}: {},", quoted(name), quoted(text));
            }
            file.push_str("      },\n");
            if let Some(mounts) = mounted(&config.mounts, declared) {
                let _ = writeln!(file, "      mounts: {mounts},");
            }
            file.push_str("    }),\n");
        }
        file.push_str("  ],\n");
    }
    file.push_str("});\n");
    file
}

fn mounted(mounts: &[(String, String)], declared: impl Fn(&str) -> bool) -> Option<String> {
    let mounts = mounts
        .iter()
        .filter(|(service, _)| declared(service))
        .map(|(service, at)| format!("{{ service: {}, path: {} }}", quoted(service), quoted(at)))
        .collect::<Vec<_>>();
    (!mounts.is_empty()).then(|| format!("[{}]", mounts.join(", ")))
}

fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

fn ident(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) || RESERVED_NAMES.contains(&out.as_str()) {
        out.insert(0, '_');
    }
    out
}

fn key_name(key: &str) -> String {
    if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !key.starts_with(|c: char| c.is_ascii_digit())
    {
        key.to_owned()
    } else {
        quoted(key)
    }
}
