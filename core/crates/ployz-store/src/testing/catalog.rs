//! The template catalog fixture at `templates/fixture`: a copy of what getployz/templates publishes,
//! so tests never reach the network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ployz_core::config::InputFormat;
use ployz_core::{SealedIdentity, SealingPublicKey, seal_value};
use serde_json::{Value, json};
use uuid::Uuid;

use super::backend;
use crate::{
    Actor, Batch, ClusterDomain, ClusterDomainStatus, ConfigStore, CreateProject, DiffQuery,
    DomainEvidence, EnvironmentId, EnvironmentRef, Hostname, MissingTemplateSecret, OrganizationId,
    ProjectId, ProjectName, SealingRecipient, SealingTargetsQuery, SealingTargetsView,
    TemplateIndex, TemplateIndexEntry, TemplateInput, TemplateInputKind, TemplatePlanQuery,
    TemplateSpec, TemplateVariant, Trusted, template_catalog,
};

/// The fixture's directory, which holds `index.json`.
pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../templates/fixture")
}

/// The fixture's `index.json`.
pub fn index() -> TemplateIndex {
    let bytes = std::fs::read(dir().join("index.json")).expect("the fixture has index.json");
    template_catalog::parse_index(&bytes).expect("the fixture's index parses")
}

/// Template `id`'s latest spec in the fixture, its default variant if it has variants.
pub fn spec(id: &str) -> TemplateSpec {
    variant_spec(id, None)
}

/// Template `id`'s latest spec in the fixture for `variant`, or the default.
pub fn variant_spec(id: &str, variant: Option<&str>) -> TemplateSpec {
    let index = index();
    let entry = template_catalog::find(&index, id).expect("the fixture has the template");
    let variant = entry.variant(variant).expect("the fixture has the variant");
    let bytes =
        std::fs::read(dir().join(entry.spec_path(variant))).expect("the fixture has the spec");
    template_catalog::parse_spec(entry, variant, &bytes).expect("the fixture's spec parses")
}

/// Every template's latest spec in the fixture.
pub fn specs() -> Vec<TemplateSpec> {
    index()
        .templates
        .iter()
        .map(|entry| spec(entry.id.as_str()))
        .collect()
}

/// Install every template `dir`'s `index.json` lists, each of its variants, the way `ployz
/// template install` and the dashboard do: read its index entry and spec, plan it into a fresh
/// Project, make and seal its generated secrets, commit the Batch and look for broken
/// references. Each template's ID, as `<id>/<variant>` for a variant, with ployz's refusal, or
/// the secrets the person installing it must set.
pub fn check(dir: &Path) -> Vec<(String, Result<Vec<MissingTemplateSecret>, String>)> {
    #[derive(serde::Deserialize)]
    struct Raw {
        templates: Vec<serde_json::Value>,
    }
    let index = std::fs::read(dir.join("index.json"))
        .map_err(|err| format!("can't read index.json: {err}"))
        .and_then(|bytes| {
            serde_json::from_slice::<Raw>(&bytes)
                .map_err(|err| format!("The template catalog's index doesn't parse: {err}"))
        });
    match index {
        Ok(raw) => raw
            .templates
            .into_iter()
            .flat_map(|entry| {
                let id = entry
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
                    .to_owned();
                match serde_json::from_value::<TemplateIndexEntry>(entry) {
                    Err(err) => vec![(id, Err(format!("its index entry doesn't parse: {err}")))],
                    Ok(entry) if entry.variants.is_empty() => {
                        vec![(id, install(dir, &entry, None))]
                    }
                    Ok(entry) => entry
                        .variants
                        .iter()
                        .map(|variant| {
                            (
                                format!("{id}/{}", variant.id),
                                install(dir, &entry, Some(variant)),
                            )
                        })
                        .collect(),
                }
            })
            .collect(),
        Err(err) => vec![("index.json".to_owned(), Err(err))],
    }
}

fn install(
    dir: &Path,
    entry: &TemplateIndexEntry,
    variant: Option<&TemplateVariant>,
) -> Result<Vec<MissingTemplateSecret>, String> {
    let path = entry.spec_path(variant);
    let bytes =
        std::fs::read(dir.join(&path)).map_err(|err| format!("can't read {path}: {err}"))?;
    let spec = template_catalog::parse_spec(entry, variant, &bytes).map_err(|err| err.message)?;
    let listed = variant.map_or(&entry.requires, |variant| &variant.requires);
    if *listed != spec.requires {
        return Err(format!(
            "index.json lists requires {listed:?} but its spec requires {:?}",
            spec.requires
        ));
    }
    let store = backend::open();
    let who = Actor::system(OrganizationId::parse("org").expect("a valid Organization ID"));
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001")
                    .expect("a valid Project ID"),
                name: ProjectName::parse("shop").expect("a valid Project name"),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .expect("a valid Environment ID"),
                region: None,
            },
        )
        .map_err(|err| err.message)?;
    let trusted = Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: Hostname::parse("org.ployz.app").expect("a valid hostname"),
                status: ClusterDomainStatus::Ready,
            }),
            ..DomainEvidence::default()
        },
        sealing: Some(SealingRecipient {
            public_key: RECIPIENT,
        }),
        ..Trusted::default()
    };
    let inputs = filled_inputs(&spec)?;
    let mut planned = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs,
                ..TemplatePlanQuery::of(spec)
            },
        )
        .map_err(|err| err.message)?;
    seal_generated(&store, &who, &mut planned.batch)?;
    store
        .write_trusted(&who, &planned.batch, &trusted)
        .map_err(|err| err.message)?;
    let diff = store
        .read_trusted(
            &who,
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
            &trusted,
        )
        .map_err(|err| err.message)?;
    if diff.broken.is_empty() {
        Ok(planned.missing_secrets)
    } else {
        Err(format!("it has broken references: {:?}", diff.broken))
    }
}

fn filled_inputs(spec: &TemplateSpec) -> Result<BTreeMap<String, Value>, String> {
    spec.inputs
        .iter()
        .filter(|input| {
            input.required && input.default.is_none() && input.kind != TemplateInputKind::Secret
        })
        .map(|input| Ok((input.key.clone(), filled(input)?)))
        .collect()
}

fn filled(input: &TemplateInput) -> Result<Value, String> {
    match input.kind {
        TemplateInputKind::Number => Ok(json!(input.min.or(input.max).unwrap_or(0.0))),
        TemplateInputKind::Boolean => Ok(Value::Bool(false)),
        TemplateInputKind::Select => input
            .options
            .first()
            .map(|option| Value::String(option.clone()))
            .ok_or_else(|| format!("select input {} has no options", input.key)),
        TemplateInputKind::String | TemplateInputKind::Secret => {
            let shortest = input.rules.min_length.map_or(1, |min| min.max(1) as usize);
            let longest = input
                .rules
                .max_length
                .map_or(usize::MAX, |max| max as usize)
                .min(shortest + 64);
            let emails = (input.rules.format == Some(InputFormat::Email))
                .then(|| {
                    std::iter::once("admin@example.com".to_owned()).chain(
                        (shortest.max(6)..=longest)
                            .map(|length| format!("{}@b.co", "a".repeat(length - 5))),
                    )
                })
                .into_iter()
                .flatten();
            let stems = ["ployz", "Ployz1", "0123456789"]
                .into_iter()
                .flat_map(|stem| {
                    (shortest..=longest)
                        .map(move |length| stem.chars().cycle().take(length).collect())
                });
            emails
                .chain(stems)
                .find(|text| input.check_text(text).is_ok())
                .map(Value::String)
                .ok_or_else(|| {
                    format!(
                        "install-check can't make a value for required input {}; give it a default",
                        input.key
                    )
                })
        }
    }
}

const RECIPIENT: SealingPublicKey = SealingPublicKey::from_bytes([3; 32]);

fn seal_generated(store: &ConfigStore, who: &Actor, batch: &mut Batch) -> Result<(), String> {
    let targets = store
        .read(
            who,
            &SealingTargetsQuery::Edit {
                environment: batch.environment.clone(),
            },
        )
        .map_err(|err| err.message)?;
    let SealingTargetsView::Edit {
        organization,
        environment,
        services,
    } = targets
    else {
        return Err("the Store answered an Edit's sealing targets with a Sync's".to_owned());
    };
    let environment_id = Uuid::parse_str(environment.id.as_str())
        .map_err(|_| "the Environment has no ID a sealed value binds to".to_owned())?;
    batch.seal_edits(services, |edit, services, _| {
        edit.map_generated_secrets(
            |err| err.message,
            |secret| {
                secret
                    .seal_for(
                        services,
                        &environment,
                        |err| err.message,
                        |service, key, plaintext| {
                            let identity = SealedIdentity {
                                organization: organization.clone(),
                                environment: environment_id,
                                service,
                            };
                            seal_value(&RECIPIENT, &identity, key, plaintext)
                                .map_err(|err| format!("{key}: {err}"))
                        },
                    )
                    .map(Some)
            },
        )
    })
}

/// The URL of the fixture's `index.json`, served over HTTP on this machine for as long as the
/// test process runs, for `PLOYZ_TEMPLATES_URL`.
pub fn url() -> String {
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| serve(dir())).clone()
}

/// The URL of `root`'s `index.json`, served over HTTP on this machine for as long as the test
/// process runs.
pub fn serve(root: PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address = listener.local_addr().expect("a bound address");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || answer(&root, stream));
        }
    });
    format!("http://{address}/index.json")
}

fn answer(root: &Path, mut stream: std::net::TcpStream) {
    use std::io::{BufRead, Write};
    let mut reader = std::io::BufReader::new(stream.try_clone().expect("a clone of the stream"));
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => break,
            Ok(_) if header.trim().is_empty() => break,
            Ok(_) => {}
        }
    }
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let file = path
        .trim_start_matches('/')
        .split('/')
        .all(|part| !part.is_empty() && part != "..")
        .then(|| std::fs::read(root.join(path.trim_start_matches('/'))).ok())
        .flatten();
    let (status, body) = match file {
        Some(body) => ("200 OK", body),
        None => ("404 Not Found", b"not found".to_vec()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}
