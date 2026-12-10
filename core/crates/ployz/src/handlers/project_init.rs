//! `ployz init`: a `ployz.ts` written from an Environment as it stands, and the DSL's
//! types for editors under `.ployz/`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_store::EnvironmentQuery;
use serde::Serialize;
use serde_json::{Value, json};

use super::store;
use super::{Error, leaf_matches};
use crate::cli::switch;
use crate::ui::{self, Next};

const FILE: &str = "ployz.ts";
const TYPES: &str = ".ployz";
const TSCONFIG: &str = "tsconfig.json";

/// Names `ployz.ts` can't give a Service's constant.
const TAKEN: &[&str] = &[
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

/// Settings written as they read, each under the `service()` option it is.
const OPTIONS: &[(&str, &str)] = &[
    ("image", "image"),
    ("repository", "repo"),
    ("branch", "branch"),
    ("rootDir", "root"),
    ("startCommand", "start"),
    ("preDeployCommand", "preDeploy"),
    ("replicas", "replicas"),
    ("stopGracePeriod", "stopGracePeriod"),
    ("stopSignal", "stopSignal"),
    ("restartPolicy", "restartPolicy"),
    ("after", "after"),
];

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
        return out.reply(&shown, || {
            ui::stream(format_args!("Wrote {}.", shown.files.join(", ")));
        });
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
    let rows = view
        .settings
        .iter()
        .map(|row| (row.path.to_string(), row.value.clone()));
    let source = written(view.environment.project.as_str(), rows);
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

#[derive(Default)]
struct Declared {
    options: Vec<(&'static str, Value)>,
    env: Vec<(String, Option<String>)>,
}

/// `ployz.ts` declaring what `rows` hold: each Service by its source and the Settings
/// [`OPTIONS`] names, its variables with secrets as `secret.elsewhere()`, and each
/// Volume with its mounts. A Setting it leaves out is never changed by an apply.
fn written(project: &str, rows: impl IntoIterator<Item = (String, Value)>) -> String {
    let mut services: BTreeMap<String, Declared> = BTreeMap::new();
    let mut volumes: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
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
            ("env", Some(key), Value::String(text)) => {
                declared.env.push((key.to_owned(), Some(text)))
            }
            ("env", Some(key), _) => declared.env.push((key.to_owned(), None)),
            ("mounts", Some(volume), Value::String(at)) => volumes
                .entry(volume.to_owned())
                .or_default()
                .push((service.to_owned(), at)),
            (setting, None, value) => {
                if let Some((_, option)) = OPTIONS.iter().find(|(name, _)| *name == setting) {
                    declared.options.push((option, value));
                }
            }
            _ => {}
        }
    }
    services.retain(|_, declared| {
        declared
            .options
            .iter()
            .any(|(option, _)| matches!(*option, "image" | "repo"))
    });

    let mut file = String::from("import { project, secret, service, volume } from \"ployz\";\n\n");
    for (name, declared) in &services {
        let _ = writeln!(file, "const {} = service({}, {{", ident(name), quoted(name));
        for (option, value) in &declared.options {
            let _ = writeln!(file, "  {option}: {value},");
        }
        if !declared.env.is_empty() {
            file.push_str("  env: {\n");
            for (key, value) in &declared.env {
                let value = value
                    .as_ref()
                    .map_or_else(|| "secret.elsewhere()".to_owned(), |text| quoted(text));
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
        for (volume, mounts) in &volumes {
            let mounts = mounts
                .iter()
                .map(|(service, at)| {
                    format!("{{ service: {}, path: {} }}", quoted(service), quoted(at))
                })
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                file,
                "    volume({}, {{ mounts: [{mounts}] }}),",
                quoted(volume)
            );
        }
        file.push_str("  ],\n");
    }
    file.push_str("});\n");
    file
}

fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// A Service name as a TypeScript name: `api-gateway` is `apiGateway`.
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
    if out.starts_with(|c: char| c.is_ascii_digit()) || TAKEN.contains(&out.as_str()) {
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
