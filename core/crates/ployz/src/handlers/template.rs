//! Browse and install application templates from the online catalog or a local JSON file.

use std::collections::{BTreeMap, BTreeSet};

use clap::{ArgAction, ArgMatches, Command};
use ployz_core::config::{InputFormat, InputRules};
use ployz_core::{Hint, RpcErrorCode};
use ployz_store::{
    AddDomain, Hostname, TemplateDomainChoice, TemplateIndex, TemplateInput, TemplateInputKind,
    TemplatePlanQuery, TemplateSpec,
};
use serde::Serialize;
use serde_json::Value;

use super::input::{self, InputError, Source};
use super::store;
use super::{Error, leaf_matches};
use crate::cli::{base, positional, value};
use crate::coded::Coded;
use crate::template_catalog::Catalog;
use crate::ui::{self, Cell, Fields, Table};

pub(super) fn group(command: Command) -> Command {
    base(command, "Browse and install application templates").arg_required_else_help(true)
}

pub(super) fn list_command(command: Command) -> Command {
    command.about("List application templates").arg(
        value("kind", None)
            .value_parser(["template", "database"])
            .help("List only templates or only databases"),
    )
}

pub(super) fn show_command(command: Command) -> Command {
    command
        .about("Show a template's services, volumes, public routes, and inputs")
        .arg(positional("template", true).help("Template ID, such as n8n or postgres"))
        .arg(variant_arg())
}

fn variant_arg() -> clap::Arg {
    value("variant", None)
        .value_name("VARIANT")
        .help("Which variant of the template, such as queue for n8n; the default when omitted")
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
        .arg(variant_arg().conflicts_with("file"))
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

pub(super) fn list(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let kind = leaf_matches(root).get_one::<String>("kind");
    let catalog = Catalog::from_env()?;
    let mut view: TemplateIndex = super::runtime()?.block_on(catalog.index())?;
    if let Some(kind) = kind {
        view.templates
            .retain(|entry| entry.kind.as_str() == kind.as_str());
    }
    let mut table = Table::new(
        [
            "TEMPLATE",
            "KIND",
            "CATEGORY",
            "VERSION",
            "VARIANTS",
            "DESCRIPTION",
        ],
        "No templates available.",
    );
    for entry in &view.templates {
        let variants = entry
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        table.row([
            Cell::from(entry.id.to_string()),
            Cell::from(entry.kind.as_str()),
            Cell::from(entry.category.clone()),
            Cell::from(entry.app_version.clone().unwrap_or_default()),
            Cell::from(variants),
            Cell::from(entry.description.clone()),
        ]);
    }
    out.list(&view, &table).map_err(Into::into)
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
    let variant = matches.get_one::<String>("variant").map(String::as_str);
    let catalog = Catalog::from_env()?;
    let spec = &super::runtime()?.block_on(catalog.spec(id, variant))?;

    let services = spec
        .services
        .iter()
        .map(|s| match &s.source {
            ployz_store::TemplateSource::Image { image } => format!("{} ({image})", s.key),
            ployz_store::TemplateSource::Repository { repository, .. } => {
                format!("{} ({repository})", s.key)
            }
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
            let rules = input_rules(&i.rules)
                .into_iter()
                .map(|rule| format!(", {rule}"))
                .collect::<String>();
            format!("{} ({:?}, {req}{rules})", i.key, i.kind)
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut fields = Fields::new()
        .field("Template", spec.id.as_deref().unwrap_or(&spec.name))
        .field("Name", &spec.name)
        .field("Kind", spec.kind.as_str())
        .field("Category", &spec.category);
    if let Some(variant) = &spec.variant {
        fields = fields.field("Variant", variant.as_str());
    }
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
        .map_err(Into::into)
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
    let spec = load_spec(matches)?;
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
        def.check_text(&text)
            .map_err(|err| Error::usage(err.message))?;
        user_secrets.insert(key.to_owned(), text);
    }

    let store = store::store(root)?;
    let missing: Vec<String> = spec
        .inputs
        .iter()
        .filter(|def| {
            def.kind == TemplateInputKind::Secret
                && def.required
                && !user_secrets.contains_key(&def.key)
        })
        .map(|def| def.key.clone())
        .collect();
    let awaiting = if !missing.is_empty() && store.awaits_server(&environment)? {
        if let Some(key) = user_secrets.keys().next() {
            return Err(Error::usage(format!(
                "{key}: set at deploy. Your organization has no server yet to seal it to."
            ))
            .hint(Hint::Next("Run it again without --secret-file".into())));
        }
        missing
    } else {
        Vec::new()
    };
    for def in &spec.inputs {
        if awaiting.is_empty()
            && def.kind == TemplateInputKind::Secret
            && def.required
            && !user_secrets.contains_key(&def.key)
        {
            let rules = input_rules(&def.rules);
            let question = if rules.is_empty() {
                format!("Secret value for {}", def.key)
            } else {
                format!("Secret value for {} ({})", def.key, rules.join(", "))
            };
            let value = ui::secret(
                &question,
                |why| {
                    Error::secret_required(format!(
                        "{}: Ployz can't ask for the secret, as {why}. Pass --secret-file {}=PATH.",
                        def.key, def.key
                    ))
                },
                "Cancelled. Nothing was staged.",
            )?;
            def.check_text(&value)
                .map_err(|err| Error::usage(err.message))?;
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
    let mut plan = store.read(&TemplatePlanQuery {
        environment,
        spec: Box::new(spec.clone()),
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
            let retry_cmd = domain_add_command(
                domain,
                &hostname,
                &plan.environment.project.to_string(),
                &plan.environment.name.to_string(),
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
    for key in &awaiting {
        fields = fields.field(key.clone(), "set at deploy");
    }
    let done = out.fields(&view, &fields)?;
    ui::hint(&Hint::Next(store::next(matches, &["deploy"])));
    Ok(done)
}

/// The paths in `raw` that reading it as a spec dropped. A catalog reader ignores fields it
/// doesn't know; a file a person wrote is checked, so a misspelled field never installs as if
/// it were absent. A dropped empty or `false` value is a default the spec doesn't write back.
fn unread_fields(raw: &Value, read: &Value, at: &str, out: &mut Vec<String>) {
    let path = |key: &str| {
        if at.is_empty() {
            key.to_owned()
        } else {
            format!("{at}.{key}")
        }
    };
    match (raw, read) {
        (Value::Object(raw), Value::Object(read)) => {
            for (key, value) in raw {
                match read.get(key) {
                    Some(kept) => unread_fields(value, kept, &path(key), out),
                    None if is_default(value) => {}
                    None => out.push(path(key)),
                }
            }
        }
        (Value::Array(raw), Value::Array(read)) => {
            for (index, (value, kept)) in raw.iter().zip(read).enumerate() {
                unread_fields(value, kept, &path(&index.to_string()), out);
            }
        }
        _ => {}
    }
}

fn is_default(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(true) | Value::Number(_) | Value::String(_) => false,
    }
}

/// The template to install: the catalog's latest version of an ID, or a local file.
pub(super) fn load_spec(matches: &ArgMatches) -> Result<TemplateSpec, Error> {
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
        let raw: Value = serde_json::from_str(&text).map_err(|err| {
            Error::caused(RpcErrorCode::InvalidArgument, "Invalid template JSON", err)
        })?;
        let spec: TemplateSpec = serde_json::from_value(raw.clone()).map_err(|err| {
            Error::caused(RpcErrorCode::InvalidArgument, "Invalid template JSON", err)
        })?;
        let read = serde_json::to_value(&spec)
            .map_err(|err| Error::caused(RpcErrorCode::Internal, "Invalid template JSON", err))?;
        let mut unknown = Vec::new();
        unread_fields(&raw, &read, "", &mut unknown);
        if !unknown.is_empty() {
            return Err(Error::usage(format!(
                "--file {path} sets {}, which this version of Ployz doesn't read. Fix the spelling, or update Ployz.",
                unknown.join(", ")
            )));
        }
        ployz_store::validate_template_spec(&spec).map_err(|err| Error::usage(err.message))?;
        return Ok(spec);
    }
    if let Some(id) = matches.get_one::<String>("template") {
        let catalog = Catalog::from_env()?;
        let variant = matches.get_one::<String>("variant").map(String::as_str);
        return Ok(super::runtime()?.block_on(catalog.spec(id, variant))?);
    }
    Err(Error::usage(
        "Give a template ID or --file PATH (use --file - for stdin).",
    ))
}

fn domain_add_command(
    domain: &AddDomain,
    hostname: &str,
    project: &str,
    environment: &str,
) -> String {
    let mut words = vec![
        "ployz".to_owned(),
        "domain".to_owned(),
        "add".to_owned(),
        domain.service.to_string(),
        hostname.to_owned(),
        "--project".to_owned(),
        project.to_owned(),
        "--env".to_owned(),
        environment.to_owned(),
    ];
    if let Some(port) = domain.port.flatten() {
        words.extend(["--port".to_owned(), port.to_string()]);
    }
    if let Some(None) = &domain.login {
        words.push("--login=off".to_owned());
    }
    if let Some(Some(login)) = &domain.login {
        words.push("--login".to_owned());
        for path in &login.open {
            words.extend(["--login-open".to_owned(), path.clone()]);
        }
        for path in &login.only {
            words.extend(["--login-only".to_owned(), path.clone()]);
        }
        if let Some(header) = &login.user_header {
            words.push(format!("--login-user-header={header}"));
        }
    }
    shell_words::join(words)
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

fn input_rules(rules: &InputRules) -> Vec<String> {
    let mut shown = Vec::new();
    match (rules.min_length, rules.max_length) {
        (Some(min), Some(max)) => shown.push(format!("{min}-{max} characters")),
        (Some(min), None) => shown.push(format!("at least {min} characters")),
        (None, Some(max)) => shown.push(format!("at most {max} characters")),
        (None, None) => {}
    }
    if rules.format == Some(InputFormat::Email) {
        shown.push("an email address".to_owned());
    }
    if let Some(pattern) = &rules.pattern {
        shown.push(format!("matching {pattern}"));
    }
    shown
}

fn trim_trailing_newline(text: &mut String) {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Command;
    use ployz_core::ServiceName;
    use ployz_core::config::ServiceRouteLogin;
    use ployz_store::AddDomain;

    use super::super::domain;

    #[test]
    fn the_domain_retry_command_keeps_the_whole_login() {
        let login = ServiceRouteLogin {
            open: vec!["/hooks/it's here/*".to_owned()],
            only: Vec::new(),
            user_header: Some("-User".to_owned()),
        };
        let add = AddDomain {
            environment: Default::default(),
            service: ServiceName::parse("web").unwrap(),
            hostname: None,
            prefix: None,
            port: Some(Some(3000)),
            login: None,
            only_add: false,
        };
        for login in [Some(login), None] {
            let add = AddDomain {
                login: Some(login.clone()),
                ..add.clone()
            };
            let command = super::domain_add_command(&add, "app.example.com", "acme", "prod");
            let words = shell_words::split(&command).unwrap();
            let matches = domain::add_command(Command::new("add"))
                .try_get_matches_from(words.iter().skip(2))
                .unwrap();
            assert_eq!(
                domain::login_arg(&matches)
                    .ok()
                    .and_then(domain::LoginEdit::field),
                Some(login)
            );
        }
    }
}
