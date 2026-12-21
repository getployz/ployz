//! Browse and install the templates the dashboard offers, from the same catalog. Installing
//! one stages each of its Services as a new one, with every generated password made and
//! sealed on this computer, and each Volume left for `ployz volume add` to place.

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use base64::Engine as _;
use clap::{ArgMatches, Command};
use ployz_core::patch::Patch;
use ployz_core::{DockerVolumeName, Hint, ProvisionedVolumeMaximumBytes, ServiceName};
use serde::Deserialize;
use serde_json::json;

use super::authoring::{Authoring, Typed};
use super::service::authored;
use super::setting::Setting;
use super::{Error, leaf_matches, place, runtime, volume};
use crate::cli::{base, positional};
use crate::ui::{self, Answer, Cell, Done, Table};

/// The catalog the dashboard ships, read at build time so both offer the same templates.
const CATALOG: &str = include_str!("../../../ployz-sdk/templates.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    templates: Vec<Template>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    id: String,
    name: String,
    summary: String,
    /// Secrets made once per install, shared by every Service that names them.
    secrets: Vec<String>,
    services: Vec<TemplateService>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateService {
    name: String,
    image: String,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    environment: BTreeMap<String, String>,
    /// Variable name to the secret it takes.
    #[serde(default)]
    secrets: BTreeMap<String, String>,
    #[serde(default)]
    volume: Option<TemplateVolume>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateVolume {
    name: String,
    target: String,
    gib: u64,
}

fn catalog() -> Catalog {
    serde_json::from_str(CATALOG).expect("the built-in template catalog parses")
}

fn find<'a>(catalog: &'a Catalog, id: &str) -> Result<&'a Template, Error> {
    (catalog.templates.iter())
        .find(|template| template.id == id)
        .ok_or_else(|| {
            Error::not_found(format!("No template is called {id}.")).hint(Hint::Valid(
                catalog.templates.iter().map(|t| t.id.clone()).collect(),
            ))
        })
}

pub(super) fn group(command: Command) -> Command {
    base(command, "Browse and install application templates").arg_required_else_help(true)
}

pub(super) fn list_command(command: Command) -> Command {
    command.about("List application templates")
}

pub(super) fn show_command(command: Command) -> Command {
    command
        .about("Show what a template adds")
        .arg(positional("template", true).help("Template ID, such as mysql or postgres"))
}

pub(super) fn install_command(command: Command) -> Command {
    place::scoped(base(command, "Stage a template's services"))
        .arg(positional("template", true).help("Template ID, such as mysql or postgres"))
}

pub(super) fn list(_root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let catalog = catalog();
    let mut table = Table::new(["ID", "NAME", "SERVICES", "SUMMARY"], "No templates.");
    for template in &catalog.templates {
        table.row([
            Cell::from(template.id.as_str()),
            Cell::from(template.name.as_str()),
            Cell::from(services(template)),
            Cell::from(template.summary.as_str()),
        ]);
    }
    let listed: Vec<_> = (catalog.templates.iter())
        .map(|template| json!({ "id": template.id, "name": template.name, "summary": template.summary, "services": names(template) }))
        .collect();
    Ok(out.list(&json!({ "templates": listed }), &table)?)
}

pub(super) fn show(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let catalog = catalog();
    let id = leaf_matches(root)
        .get_one::<String>("template")
        .cloned()
        .unwrap_or_default();
    let template = find(&catalog, &id)?;
    let mut table = Table::new(["SERVICE", "IMAGE", "VOLUME", "GENERATED"], "No services.");
    for service in &template.services {
        table.row([
            Cell::from(service.name.as_str()),
            Cell::from(service.image.as_str()),
            Cell::from(service.volume.as_ref().map_or_else(String::new, |volume| {
                format!("{} at {}, {} GiB", volume.name, volume.target, volume.gib)
            })),
            Cell::from(
                service
                    .secrets
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ]);
    }
    let shown: Vec<_> = (template.services.iter())
        .map(|service| json!({
            "name": service.name,
            "image": service.image,
            "command": service.command,
            "environment": service.environment,
            "generated": service.secrets.keys().collect::<Vec<_>>(),
            "volume": service.volume.as_ref().map(|volume| json!({ "name": volume.name, "target": volume.target, "gib": volume.gib })),
        }))
        .collect();
    Ok(out.list(
        &json!({ "id": template.id, "name": template.name, "summary": template.summary, "services": shown }),
        &table,
    )?)
}

/// Stage every Service of a template as a new one, its secrets generated and sealed here.
pub(super) fn install(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let catalog = catalog();
    let id = leaf_matches(root)
        .get_one::<String>("template")
        .cloned()
        .unwrap_or_default();
    let template = find(&catalog, &id)?;
    let secrets: BTreeMap<&str, String> = (template.secrets.iter())
        .map(|secret| Ok((secret.as_str(), generated()?)))
        .collect::<Result<_, Error>>()?;
    let mut drafts = Vec::new();
    for service in &template.services {
        let name = ServiceName::parse(&service.name)?;
        let mut spec = authored::draft(&name);
        let mut edits = vec![(Setting::Image, service.image.clone())];
        if let Some(command) = &service.command {
            edits.push((Setting::Command, shell_words::join(command)));
        }
        for (key, value) in &service.environment {
            edits.push((Setting::Var(key.clone()), value.clone()));
        }
        authored::apply(&mut spec, edits)?;
        let mounts = match &service.volume {
            Some(volume) => vec![(
                DockerVolumeName::parse(&volume.name)?,
                volume.target.clone(),
                size(volume.gib),
            )],
            None => Vec::new(),
        };
        drafts.push((name, spec, mounts, &service.secrets));
    }
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        if !secrets.is_empty() {
            authoring.trust_sealing(root).await?;
        }
        let base = authoring.base();
        let namespace = &authoring.namespace;
        for (name, spec, mounts, _) in &mut drafts {
            if base.services().any(|(_, running, _)| running == name) {
                return Err(taken(name, namespace));
            }
            authored::mount(&authoring, spec, mounts).await?;
        }
        authoring
            .staging
            .update(namespace, |patch| {
                // Checked against what is staged now, so a draft staged since is never replaced or shared.
                let wanted: Vec<_> = (drafts.iter())
                    .map(|(name, _, mounts, _)| (name, mounts.iter().map(|(volume, ..)| volume).collect()))
                    .collect();
                refuse_staged(patch, &wanted, namespace)?;
                for (name, spec, _, sealed) in &drafts {
                    patch.put_new(spec.clone());
                    for (key, secret) in sealed.iter() {
                        let plaintext = secrets.get(secret.as_str()).ok_or_else(|| {
                            Error::coded(
                                ployz_core::RpcErrorCode::Internal,
                                format!("{} names a secret, {secret}, it doesn't make.", template.name),
                            )
                        })?;
                        let named = authoring.named(&base, patch, name.as_str())?;
                        authoring.stage(patch, named, &Setting::Var(key.clone()), Typed::Secret(plaintext.clone()))?;
                    }
                }
                Ok::<_, Error>(())
            })
            .await?;
        let volumes: Vec<&str> = (template.services.iter())
            .filter_map(|service| service.volume.as_ref().map(|volume| volume.name.as_str()))
            .collect();
        let proposed = authoring.staging.proposes();
        // A Volume's first copy starts on the Server `volume add` names, so that comes first.
        let sentence = match (&volumes[..], proposed) {
            ([first, ..], false) => format!(
                "Staged {} in {namespace}; ployz volume add {first} makes its volume on a Server and starts it.",
                services(template),
            ),
            _ => authoring.said_staged(&services(template)),
        };
        let done = out.done(
            &json!({ "namespace": namespace, "template": template.id, "services": names(template), "volumes": volumes, "proposed": proposed }),
            sentence,
        )?;
        if let ([first, ..], false) = (&volumes[..], proposed) {
            ui::hint(&Hint::Next(format!("ployz volume add {first} --server SERVER")));
        }
        Ok(done)
    })
}

/// Refuse a Service name a draft in `patch` already has, and a Volume a draft already mounts:
/// `volume add` would start both drafts on one Volume.
fn refuse_staged(
    patch: &Patch,
    wanted: &[(&ServiceName, Vec<&DockerVolumeName>)],
    namespace: &ployz_core::Namespace,
) -> Result<(), Error> {
    for (name, volumes) in wanted {
        if patch
            .new_services()
            .iter()
            .any(|draft| draft.name == **name)
        {
            return Err(taken(name, namespace));
        }
        for volume in volumes {
            if let Some((other, ..)) = volume::declared(patch, volume).first() {
                return Err(Error::conflict(format!(
                    "Volume {volume} is already staged for {other} in {namespace}."
                ))
                .hint(Hint::Next(format!("ployz discard {other}"))));
            }
        }
    }
    Ok(())
}

fn taken(name: &ServiceName, namespace: &ployz_core::Namespace) -> Error {
    Error::conflict(format!("{name} is already a Service in {namespace}."))
}

fn names(template: &Template) -> Vec<&str> {
    template
        .services
        .iter()
        .map(|service| service.name.as_str())
        .collect()
}

fn services(template: &Template) -> String {
    names(template).join(", ")
}

fn size(gib: u64) -> ProvisionedVolumeMaximumBytes {
    ProvisionedVolumeMaximumBytes::new(
        NonZeroU64::new(gib * 1024 * 1024 * 1024).expect("a template's volume has a size"),
    )
}

/// A password a person never types: 24 random bytes, base64url, as the dashboard makes.
fn generated() -> Result<String, Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::Internal,
            "This computer gave no random bytes for a password.",
            error,
        )
    })?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged(namespace: &ployz_core::Namespace, service: &str, volume: &str) -> Patch {
        let name = ServiceName::parse(service).unwrap();
        let volume = DockerVolumeName::parse(volume).unwrap();
        let birth = ployz_core::VolumeBirth {
            namespace: namespace.clone(),
            name: volume.to_string(),
            made_at: ployz_core::authority::Timestamp::now(),
            nonce: ployz_core::BirthNonce::from_bytes([7; 16]),
            adopts: None,
            first_on: None,
            restored: false,
        };
        let mut spec = serde_json::to_value(authored::draft(&name)).unwrap();
        let graph = ployz_client::patch::volume_mount(&volume, size(5), &birth, "/data");
        if let (Some(spec), serde_json::Value::Object(graph)) = (spec.as_object_mut(), graph) {
            spec.extend(graph);
        }
        let mut patch = Patch::empty(namespace.clone());
        patch.put_new(serde_json::from_value(spec).unwrap());
        patch
    }

    /// Two drafts that mount one Volume would both start on it, so a template refuses a name
    /// or a Volume that a draft staged since already has.
    #[test]
    fn a_staged_name_or_volume_is_refused() {
        let namespace = ployz_core::Namespace::parse("shop--production").unwrap();
        let patch = staged(&namespace, "db", "mysql-data");
        let mysql = ServiceName::parse("mysql").unwrap();
        let db = ServiceName::parse("db").unwrap();
        let data = DockerVolumeName::parse("mysql-data").unwrap();
        let other = DockerVolumeName::parse("mongodb-data").unwrap();

        let shared = refuse_staged(&patch, &[(&mysql, vec![&data])], &namespace).unwrap_err();
        assert!(
            shared
                .to_string()
                .contains("Volume mysql-data is already staged for db"),
            "{shared}"
        );
        let renamed = refuse_staged(&patch, &[(&db, vec![&other])], &namespace).unwrap_err();
        assert!(
            renamed.to_string().contains("db is already a Service"),
            "{renamed}"
        );
        refuse_staged(&patch, &[(&mysql, vec![&other])], &namespace).unwrap();
    }

    /// The catalog is bytes the dashboard reads too: every template parses, every secret a
    /// Service names is one the template makes, and every name is one the Servers accept.
    #[test]
    fn every_template_in_the_shared_catalog_installs() {
        let catalog = catalog();
        for template in &catalog.templates {
            for service in &template.services {
                ServiceName::parse(&service.name).unwrap();
                for secret in service.secrets.values() {
                    assert!(
                        template.secrets.contains(secret),
                        "{} names {secret}",
                        template.id
                    );
                }
                if let Some(volume) = &service.volume {
                    DockerVolumeName::parse(&volume.name).unwrap();
                    assert!(volume.target.starts_with('/'));
                }
            }
        }
    }
}
