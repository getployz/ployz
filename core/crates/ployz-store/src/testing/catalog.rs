//! The template catalog fixture at `templates/fixture`: a copy of what getployz/templates publishes,
//! so tests never reach the network.

use std::path::{Path, PathBuf};

use super::backend;
use crate::{
    Actor, ClusterDomain, ClusterDomainStatus, CreateProject, DiffQuery, DomainEvidence,
    EnvironmentId, EnvironmentRef, Hostname, OrganizationId, ProjectId, ProjectName,
    SealingRecipient, TemplateIndex, TemplateIndexEntry, TemplatePlanQuery, TemplateSpec, Trusted,
    template_catalog,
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

/// Template `id`'s latest spec in the fixture.
pub fn spec(id: &str) -> TemplateSpec {
    let index = index();
    let entry = template_catalog::find(&index, id).expect("the fixture has the template");
    let bytes = std::fs::read(dir().join(entry.spec_path())).expect("the fixture has the spec");
    template_catalog::parse_spec(entry, &bytes).expect("the fixture's spec parses")
}

/// Every template's latest spec in the fixture.
pub fn specs() -> Vec<TemplateSpec> {
    index()
        .templates
        .iter()
        .map(|entry| spec(entry.id.as_str()))
        .collect()
}

/// Install every template `dir`'s `index.json` lists the way `ployz template install` and the
/// dashboard do: read its index entry and spec, plan it into a fresh Project, commit the Batch
/// and look for broken references. Each template's ID with ployz's refusal, if any.
pub fn check(dir: &Path) -> Vec<(String, Result<(), String>)> {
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
            .map(|entry| {
                let id = entry
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
                    .to_owned();
                (id, install(dir, entry))
            })
            .collect(),
        Err(err) => vec![("index.json".to_owned(), Err(err))],
    }
}

fn install(dir: &Path, entry: serde_json::Value) -> Result<(), String> {
    let entry: TemplateIndexEntry = serde_json::from_value(entry)
        .map_err(|err| format!("its index entry doesn't parse: {err}"))?;
    let bytes = std::fs::read(dir.join(entry.spec_path()))
        .map_err(|err| format!("can't read {}: {err}", entry.spec_path()))?;
    let spec = template_catalog::parse_spec(&entry, &bytes).map_err(|err| err.message)?;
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
            public_key: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        }),
        ..Trusted::default()
    };
    let planned = store
        .read(&who, &TemplatePlanQuery::of(spec))
        .map_err(|err| err.message)?;
    if !planned.missing_secrets.is_empty() {
        return Err(format!(
            "it needs secrets no install can generate: {:?}",
            planned.missing_secrets
        ));
    }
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
        Ok(())
    } else {
        Err(format!("it has broken references: {:?}", diff.broken))
    }
}

/// The URL of the fixture's `index.json`, served over HTTP on this machine for as long as the
/// test process runs, for `PLOYZ_TEMPLATES_URL`.
pub fn url() -> String {
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = listener.local_addr().expect("a bound address");
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || serve(stream));
            }
        });
        format!("http://{address}/index.json")
    })
    .clone()
}

fn serve(mut stream: std::net::TcpStream) {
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
        .then(|| std::fs::read(dir().join(path.trim_start_matches('/'))).ok())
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
