//! Browse and install application templates from the online catalog, embedded fallback, or a local JSON file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use clap::{ArgAction, ArgMatches, Command};
use ployz_core::{Hint, RpcErrorCode};
use ployz_store::{
    Hostname, TemplateDomainChoice, TemplateInput, TemplateInputKind, TemplatePlanQuery,
    TemplateSpec, TemplatesView,
};
use serde::Serialize;
use serde_json::Value;

use super::input::{self, InputError, Source};
use super::store;
use super::{Error, leaf_matches};
use crate::cli::{base, positional, value};
use crate::coded::Coded;
use crate::ui::{self, Cell, Fields, Table};

pub(super) fn group(command: Command) -> Command {
    base(command, "Browse and install application templates").arg_required_else_help(true)
}

pub(super) fn list_command(command: Command) -> Command {
    command.about("List application templates")
}

pub(super) fn show_command(command: Command) -> Command {
    command
        .about("Show a template's services, volumes, public routes, and inputs")
        .arg(positional("template", true).help("Template ID, such as n8n or postgres"))
}

pub(super) fn install_command(command: Command) -> Command {
    store::scoped(command.about("Stage an application template into an Environment"))
        .arg(
            positional("template", false)
                .conflicts_with("file")
                .help("Template ID, such as n8n or postgres"),
        )
        .arg(
            value("file", None)
                .value_name("PATH")
                .conflicts_with("template")
                .help("Install a TemplateSpec JSON file from PATH, or - for stdin"),
        )
        .arg(
            value("name", None)
                .value_name("PREFIX")
                .help("Prefix for staged Service, Volume, and Config names"),
        )
        .arg(
            value("set", None)
                .action(ArgAction::Append)
                .value_name("KEY=VALUE")
                .help("Set a non-secret template input; repeatable (refuses secret inputs)"),
        )
        .arg(
            value("secret-file", None)
                .action(ArgAction::Append)
                .value_name("KEY=PATH")
                .help("Read a secret template input from PATH (- for stdin); repeatable"),
        )
        .arg(
            value("domain", None)
                .action(ArgAction::Append)
                .value_name("MEMBER=generated|HOST|none")
                .help("Override a public member's domain; repeatable"),
        )
}

pub(super) fn list(_root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let view = TemplatesView {
        templates: load_catalog(),
    };
    let mut table = Table::new(
        ["TEMPLATE", "CATEGORY", "SERVICES", "VERSION", "DESCRIPTION"],
        "No templates available.",
    );
    for spec in &view.templates {
        let id = spec.id.as_deref().unwrap_or(spec.name.as_str());
        let services = spec
            .services
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let version = spec.app_version.as_deref().unwrap_or("");
        table.row([
            Cell::from(id.to_owned()),
            Cell::from(spec.category.clone()),
            Cell::from(services),
            Cell::from(version.to_owned()),
            Cell::from(spec.description.clone()),
        ]);
    }
    out.list(&view, &table)
}

#[derive(Serialize)]
struct ShowView<'a> {
    template: &'a TemplateSpec,
}

pub(super) fn show(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let id = matches
        .get_one::<String>("template")
        .map(String::as_str)
        .unwrap_or_default();
    let catalog = load_catalog();
    let Some(spec) = find_in_catalog(&catalog, id) else {
        let valid: Vec<String> = catalog.iter().filter_map(|t| t.id.clone()).collect();
        return Err(
            Error::not_found(format!("There is no {id} template.")).hint(Hint::Valid(valid))
        );
    };

    let services = spec
        .services
        .iter()
        .map(|s| {
            let ployz_store::TemplateSource::Image { image } = &s.source;
            format!("{} ({image})", s.key)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let volumes = spec
        .volumes
        .iter()
        .map(|v| v.key.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let public_routes = spec
        .services
        .iter()
        .filter_map(|s| {
            let public = s.public.as_ref()?;
            Some(match public.port {
                Some(port) => format!("{}:{port}", s.key),
                None => s.key.clone(),
            })
        })
        .collect::<Vec<_>>()
        .join(", ");
    let inputs = spec
        .inputs
        .iter()
        .map(|i| {
            let req = if i.required { "required" } else { "optional" };
            format!("{} ({:?}, {req})", i.key, i.kind)
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut fields = Fields::new()
        .field("Template", spec.id.as_deref().unwrap_or(&spec.name))
        .field("Name", &spec.name)
        .field("Category", &spec.category);
    if let Some(app_version) = &spec.app_version {
        fields = fields.field("App version", app_version);
    }
    fields = fields
        .field("Description", &spec.description)
        .field("Services", services);
    if !volumes.is_empty() {
        fields = fields.field("Volumes", volumes);
    }
    if !public_routes.is_empty() {
        fields = fields.field("Public routes", public_routes);
    }
    if !inputs.is_empty() {
        fields = fields.field("Inputs", inputs);
    }
    out.fields(&ShowView { template: spec }, &fields)
}

#[derive(Serialize)]
struct InstalledView {
    template: String,
    environment: String,
    services: BTreeMap<String, String>,
    volumes: BTreeMap<String, String>,
    configs: BTreeMap<String, String>,
    domains: Vec<String>,
}

pub(super) fn install(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let environment = store::environment(matches)?;
    let (template_id, inline_spec, spec) = load_spec(matches)?;
    let input_defs: BTreeMap<&str, &TemplateInput> = spec
        .inputs
        .iter()
        .map(|input| (input.key.as_str(), input))
        .collect();

    let mut inputs = BTreeMap::new();
    for raw in matches.get_many::<String>("set").into_iter().flatten() {
        let (key, val) = split_pair(raw, "--set")?;
        let Some(def) = input_defs.get(key) else {
            return Err(Error::usage(format!(
                "Template {} has no input {key}.",
                spec.id.as_deref().unwrap_or(&spec.name)
            )));
        };
        if def.kind == TemplateInputKind::Secret {
            return Err(Error::usage(format!(
                "Input {key} is a secret and cannot be passed via --set on the command line."
            ))
            .hint(Hint::Next(format!("Use --secret-file {key}=PATH instead"))));
        }
        inputs.insert(key.to_owned(), parse_input_value(def, val)?);
    }

    let mut user_secrets = BTreeMap::new();
    for raw in matches
        .get_many::<String>("secret-file")
        .into_iter()
        .flatten()
    {
        let (key, path) = split_pair(raw, "--secret-file")?;
        let Some(def) = input_defs.get(key) else {
            return Err(Error::usage(format!(
                "Template {} has no input {key}.",
                spec.id.as_deref().unwrap_or(&spec.name)
            )));
        };
        if def.kind != TemplateInputKind::Secret {
            return Err(Error::usage(format!(
                "Input {key} is not a secret input; pass it with --set {key}=VALUE."
            )));
        }
        let mut text = input::read_text(Source::of(path), "a secret").map_err(|err| match err {
            InputError::Unreadable {
                source: Source::Path(path),
                error,
            } => Error::caused(
                error.code(),
                format!("Can't read --secret-file {path}"),
                error,
            ),
            other @ (InputError::Unreadable { .. }
            | InputError::TooLong { .. }
            | InputError::NotText { .. }) => other.into(),
        })?;
        trim_trailing_newline(&mut text);
        user_secrets.insert(key.to_owned(), text);
    }

    for def in &spec.inputs {
        if def.kind == TemplateInputKind::Secret
            && def.required
            && !user_secrets.contains_key(&def.key)
        {
            let value = ui::secret(
                &format!("Secret value for {}", def.key),
                |why| {
                    Error::secret_required(format!(
                        "{}: Ployz can't ask for the secret, as {why}. Pass --secret-file {}=PATH.",
                        def.key, def.key
                    ))
                },
                "Cancelled. Nothing was staged.",
            )?;
            user_secrets.insert(def.key.clone(), value);
        }
    }

    let mut domains = BTreeMap::new();
    for raw in matches.get_many::<String>("domain").into_iter().flatten() {
        let (member, target) = split_pair(raw, "--domain")?;
        let choice = match target {
            "generated" => TemplateDomainChoice::Generated,
            "none" => TemplateDomainChoice::None,
            host => TemplateDomainChoice::Custom {
                hostname: Hostname::parse(host.to_owned())
                    .map_err(|err| Error::from(err).context(format!("Invalid domain {host}")))?,
            },
        };
        domains.insert(member.to_owned(), choice);
    }

    let secret_inputs_provided: BTreeSet<String> = user_secrets.keys().cloned().collect();
    let store = store::store(root)?;
    let mut plan = store.read(&TemplatePlanQuery {
        environment,
        template_id,
        spec: inline_spec.map(Box::new),
        name: matches.get_one::<String>("name").cloned(),
        inputs,
        secret_inputs_provided,
        domains,
    })?;

    plan.apply_user_secrets(&user_secrets)?;
    let sealed_batch = store.seal_batch(plan.batch, |err| store.fail(err))?;
    store.write(&sealed_batch)?;

    let mut added_domains = Vec::new();
    for domain in &plan.post_batch_domains {
        let added = store.write(domain).map_err(|err| {
            let staged_services = plan
                .services
                .values()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let hostname = domain
                .hostname
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let port_flag = domain
                .port
                .map_or_else(String::new, |port| format!(" --port {port}"));
            let retry_cmd = format!(
                "ployz domain add {} {hostname} --project {} --env {}{port_flag}",
                domain.service, plan.environment.project, plan.environment.name
            );
            err.hint(Hint::Next(format!(
                "Staged services ({staged_services}) are already saved; retry only the domain attachment: {retry_cmd}"
            )))
        })?;
        added_domains.push(added.written.domain.shown().to_owned());
    }

    let view = InstalledView {
        template: spec.id.clone().unwrap_or_else(|| spec.name.clone()),
        environment: plan.environment.to_string(),
        services: plan
            .services
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        volumes: plan
            .volumes
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        configs: plan
            .configs
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        domains: added_domains,
    };

    let services_list = view
        .services
        .values()
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let mut fields = Fields::new()
        .field("Template", &view.template)
        .field("Environment", &view.environment)
        .field("Services", services_list);
    if !view.volumes.is_empty() {
        fields = fields.field(
            "Volumes",
            view.volumes
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if !view.configs.is_empty() {
        fields = fields.field(
            "Configs",
            view.configs
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if !view.domains.is_empty() {
        fields = fields.field("Custom domains", view.domains.join(", "));
    }
    let done = out.fields(&view, &fields)?;
    ui::hint(&Hint::Next(store::next(matches, &["deploy"])));
    Ok(done)
}

fn load_spec(
    matches: &ArgMatches,
) -> Result<(Option<String>, Option<TemplateSpec>, TemplateSpec), Error> {
    if let Some(path) = matches.get_one::<String>("file") {
        let text = input::read_text(Source::of(path), "a template").map_err(|err| match err {
            InputError::Unreadable {
                source: Source::Path(path),
                error,
            } => Error::caused(error.code(), format!("Can't read --file {path}"), error),
            other @ (InputError::Unreadable { .. }
            | InputError::TooLong { .. }
            | InputError::NotText { .. }) => other.into(),
        })?;
        let spec: TemplateSpec = serde_json::from_str(&text).map_err(|err| {
            Error::caused(RpcErrorCode::InvalidArgument, "Invalid template JSON", err)
        })?;
        ployz_store::validate_template_spec(&spec).map_err(|err| Error::usage(err.message))?;
        return Ok((None, Some(spec.clone()), spec));
    }
    if let Some(id) = matches.get_one::<String>("template") {
        let catalog = load_catalog();
        let Some(spec) = find_in_catalog(&catalog, id).cloned() else {
            let valid: Vec<String> = catalog.iter().filter_map(|t| t.id.clone()).collect();
            return Err(
                Error::not_found(format!("There is no {id} template.")).hint(Hint::Valid(valid))
            );
        };
        if ployz_store::find_template(id) == Some(&spec) {
            return Ok((Some(id.clone()), None, spec));
        }
        return Ok((None, Some(spec.clone()), spec));
    }
    Err(Error::usage(
        "Give a template ID or --file PATH (use --file - for stdin).",
    ))
}

fn split_pair<'a>(raw: &'a str, flag: &str) -> Result<(&'a str, &'a str), Error> {
    raw.split_once('=')
        .ok_or_else(|| Error::usage(format!("{flag} expects KEY=VALUE, got {raw}.")))
}

fn parse_input_value(def: &TemplateInput, raw: &str) -> Result<Value, Error> {
    match def.kind {
        TemplateInputKind::String | TemplateInputKind::Select => Ok(Value::String(raw.to_owned())),
        TemplateInputKind::Number => {
            if let Ok(int) = raw.parse::<i64>() {
                Ok(Value::Number(int.into()))
            } else if let Ok(float) = raw.parse::<f64>()
                && let Some(num) = serde_json::Number::from_f64(float)
            {
                Ok(Value::Number(num))
            } else {
                Err(Error::usage(format!(
                    "Input {} expects a number, got {raw}.",
                    def.key
                )))
            }
        }
        TemplateInputKind::Boolean => match raw {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(Error::usage(format!(
                "Input {} expects true or false, got {raw}.",
                def.key
            ))),
        },
        TemplateInputKind::Secret => Err(Error::usage(format!(
            "Input {} is a secret and cannot be passed via --set.",
            def.key
        ))),
    }
}

fn trim_trailing_newline(text: &mut String) {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
}

const DEFAULT_TEMPLATES_URL: &str = "https://getployz.github.io/templates/specs.json";
const ONLINE_FETCH_TIMEOUT: Duration = Duration::from_secs(2);
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

fn load_catalog() -> Vec<TemplateSpec> {
    let url = resolve_templates_url(std::env::var("PLOYZ_TEMPLATES_URL").ok().as_deref());
    let cache_path = default_cache_path();
    load_catalog_with(url.as_deref(), cache_path.as_deref())
}

fn resolve_templates_url(configured: Option<&str>) -> Option<String> {
    match configured {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("off")
                || trimmed.eq_ignore_ascii_case("none")
            {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        None if cfg!(test) => None,
        None => Some(DEFAULT_TEMPLATES_URL.to_owned()),
    }
}

fn default_cache_path() -> Option<PathBuf> {
    cache_path_under(
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn cache_path_under(
    xdg_cache_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let base = xdg_cache_home
        .map(Path::new)
        .filter(|dir| dir.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| home.map(PathBuf::from).map(|dir| dir.join(".cache")))?;
    Some(base.join("ployz").join("templates-specs.json"))
}

fn load_catalog_with(url: Option<&str>, cache_path: Option<&Path>) -> Vec<TemplateSpec> {
    let Some(url) = url else {
        return ployz_store::template_catalog().to_vec();
    };

    let cached = cache_path.and_then(read_cached_catalog);
    if let Some((specs, is_fresh)) = &cached
        && *is_fresh
    {
        return specs.clone();
    }

    if let Some(specs) = fetch_online_catalog(url) {
        if let Some(path) = cache_path {
            let _ = write_cached_catalog(path, &specs);
        }
        return specs;
    }

    if let Some((specs, _)) = cached {
        return specs;
    }
    ployz_store::template_catalog().to_vec()
}

fn find_in_catalog<'a>(catalog: &'a [TemplateSpec], id: &str) -> Option<&'a TemplateSpec> {
    catalog.iter().find(|spec| spec.id.as_deref() == Some(id))
}

fn parse_and_validate_catalog(bytes: &[u8]) -> Option<Vec<TemplateSpec>> {
    let specs: Vec<TemplateSpec> = serde_json::from_slice(bytes).ok()?;
    if specs.is_empty() {
        return None;
    }
    for spec in &specs {
        if ployz_store::validate_template_spec(spec).is_err() {
            return None;
        }
    }
    Some(specs)
}

fn read_cached_catalog(path: &Path) -> Option<(Vec<TemplateSpec>, bool)> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let is_fresh = SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age < CACHE_TTL);
    let bytes = fs::read(path).ok()?;
    let specs = parse_and_validate_catalog(&bytes)?;
    Some((specs, is_fresh))
}

fn write_cached_catalog(path: &Path, specs: &[TemplateSpec]) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(specs).map_err(std::io::Error::other)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn fetch_online_catalog(url: &str) -> Option<Vec<TemplateSpec>> {
    let runtime = super::runtime().ok()?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(ONLINE_FETCH_TIMEOUT)
            .build()
            .ok()?;
        let response = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response.bytes().await.ok()?;
        parse_and_validate_catalog(&bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(status: &str, body: String) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let addr = listener.local_addr().expect("local addr");
        let status = status.to_owned();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://{addr}/specs.json"), handle)
    }

    #[test]
    fn resolve_url_respects_disable_values_and_test_default() {
        assert_eq!(resolve_templates_url(None), None);
        assert_eq!(resolve_templates_url(Some("")), None);
        assert_eq!(resolve_templates_url(Some("off")), None);
        assert_eq!(resolve_templates_url(Some("NONE")), None);
        assert_eq!(
            resolve_templates_url(Some(" https://example.test/specs.json ")),
            Some("https://example.test/specs.json".to_owned())
        );
    }

    #[test]
    fn load_catalog_fetches_valid_online_spec_and_caches_it() {
        let mut custom = ployz_store::find_template("postgres")
            .expect("embedded postgres template")
            .clone();
        custom.id = Some("custom-online".to_owned());
        custom.name = "Custom Online".to_owned();
        let body = serde_json::to_string(&vec![custom]).expect("serialize spec");

        let (url, handle) = serve_once("200 OK", body);
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("templates-specs.json");

        let fetched = load_catalog_with(Some(&url), Some(&cache_path));
        handle.join().expect("server thread finished");

        assert_eq!(fetched.len(), 1);
        assert_eq!(
            fetched.first().and_then(|s| s.id.as_deref()),
            Some("custom-online")
        );
        assert!(cache_path.exists());

        // Second call uses the fresh disk cache without hitting the closed server.
        let cached = load_catalog_with(Some(&url), Some(&cache_path));
        assert_eq!(cached, fetched);
    }

    #[test]
    fn load_catalog_falls_back_to_embedded_on_invalid_or_offline_response() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("templates-specs.json");

        let (invalid_url, handle) = serve_once("200 OK", "not valid json".to_owned());
        let from_invalid = load_catalog_with(Some(&invalid_url), Some(&cache_path));
        handle.join().expect("server thread finished");
        assert_eq!(from_invalid, ployz_store::template_catalog().to_vec());

        // Closed port triggers immediate connection refused -> embedded fallback.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let closed_addr = listener.local_addr().expect("local addr");
        drop(listener);
        let offline_url = format!("http://{closed_addr}/specs.json");
        let from_offline = load_catalog_with(Some(&offline_url), Some(&cache_path));
        assert_eq!(from_offline, ployz_store::template_catalog().to_vec());
    }
}
