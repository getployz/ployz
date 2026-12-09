//! The template catalog fixture at `templates/fixture`: a copy of what getployz/templates publishes,
//! so tests never reach the network.

use std::path::{Path, PathBuf};

use crate::{TemplateIndex, TemplateSpec, template_catalog};

/// The fixture's directory, which holds `index.json`.
pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../templates/fixture")
}

/// The fixture's `index.json`.
pub fn index() -> TemplateIndex {
    index_in(&dir())
}

/// Template `id`'s latest spec in the fixture.
pub fn spec(id: &str) -> TemplateSpec {
    spec_in(&dir(), &index(), id)
}

/// Every template's latest spec in the fixture.
pub fn specs() -> Vec<TemplateSpec> {
    specs_in(&dir())
}

/// Every template's latest spec in the catalog at `dir`, failing on an entry this release would
/// leave out of its picker.
pub fn specs_in(dir: &Path) -> Vec<TemplateSpec> {
    #[derive(serde::Deserialize)]
    struct Listed {
        templates: Vec<serde_json::Value>,
    }
    let bytes = std::fs::read(dir.join("index.json"))
        .unwrap_or_else(|err| panic!("{} has no index.json: {err}", dir.display()));
    let listed: Listed = serde_json::from_slice(&bytes).expect("index.json lists templates");
    let index = index_in(dir);
    assert_eq!(
        index.templates.len(),
        listed.templates.len(),
        "this release hides catalog entries: {:?}",
        listed.templates
    );
    index
        .templates
        .iter()
        .map(|entry| spec_in(dir, &index, entry.id.as_str()))
        .collect()
}

fn index_in(dir: &Path) -> TemplateIndex {
    let bytes = std::fs::read(dir.join("index.json"))
        .unwrap_or_else(|err| panic!("{} has no index.json: {err}", dir.display()));
    template_catalog::parse_index(&bytes).expect("the index parses")
}

fn spec_in(dir: &Path, index: &TemplateIndex, id: &str) -> TemplateSpec {
    let entry = template_catalog::find(index, id).expect("the catalog has the template");
    let bytes = std::fs::read(dir.join(entry.spec_path()))
        .unwrap_or_else(|err| panic!("{id}'s spec is missing: {err}"));
    template_catalog::parse_spec(entry, &bytes).unwrap_or_else(|err| panic!("{err:?}"))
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
