//! Commands Ployz Cloud publishes as data. A cloudless Cluster never needs one, so
//! `ployz` compiles none of them: it reads Cloud's manifest, grafts each entry under
//! its noun path, and runs it by posting the arguments back. A compiled command keeps
//! its name when a published one collides.

pub mod wire;

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ployz_core::{RpcError, RpcErrorCode, cloud_contract::MANIFEST_FORMAT};
use reqwest::StatusCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::{CredentialStore, LoginError};
use crate::cloud::origin::CloudOrigin;
use crate::coded::Coded;
use crate::shown::Shown;

/// The manifest one Cloud serves, as `ployz` uses it.
#[derive(Debug, Clone)]
pub struct Published {
    pub commands: Vec<PublishedCommand>,
    pub revision: String,
}

#[derive(Debug, Clone)]
pub struct PublishedCommand {
    /// The MCP tool name; snake_case, never a compiled tool's.
    pub name: String,
    /// The CLI nouns and verb, `server upgrade-policy show`.
    pub path: Vec<String>,
    pub about: String,
    /// A short label for people, when Cloud gave one.
    pub title: Option<String>,
    pub examples: Vec<String>,
    pub effect: Effect,
    /// The same call made again changes nothing more. A Cloud that predates it: only a
    /// read.
    pub idempotent: bool,
    /// It reaches past Ployz, such as an address on the internet. A Cloud that predates
    /// it: never.
    pub open_world: bool,
    /// The permission Cloud checks before running it, when Cloud said.
    pub requires: Option<String>,
    /// Whether `ployz mcp` lists it.
    pub agents: bool,
    pub args: Vec<PublishedArg>,
    /// The input JSON Schema as published; `ployz mcp` lists it unchanged.
    pub input: Value,
    pub output: Value,
    pub render: Render,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    /// `removes`: it removes or revokes something, so hosts mark it destructive.
    Write {
        ask: bool,
        removes: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Render {
    Table,
    Record,
    Message,
}

/// One input property as a CLI argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedArg {
    pub name: String,
    pub kind: ArgKind,
    pub required: bool,
    pub positional: bool,
    pub help: Option<String>,
}

/// Inputs whose flag is a compiled command's, not their own name.
const FLAG_RENAMES: [(&str, &str); 1] = [("environment", "env")];

impl PublishedArg {
    #[must_use]
    pub fn flag(&self) -> String {
        FLAG_RENAMES
            .iter()
            .find(|(input, _)| *input == self.name)
            .map_or_else(
                || self.name.replace('_', "-"),
                |(_, flag)| (*flag).to_owned(),
            )
    }
}

/// The flat schema subset a command line can carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgKind {
    Text,
    Integer,
    Boolean,
    Choice(Vec<String>),
    Texts,
}

#[derive(Debug, Error)]
pub enum PublishError {
    /// The Cloud predates published commands: `/api/cli/manifest` is not there.
    #[error("Ployz Cloud at {cloud} publishes no commands")]
    Unsupported { cloud: Shown },
    /// The Cloud has the route but this Organization cannot use it.
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Refused(RpcError),
    #[error(transparent)]
    Cloud(#[from] LoginError),
    #[error("Ployz Cloud at {cloud} sent a manifest ployz cannot read: {reason}")]
    Malformed { cloud: Shown, reason: String },
    #[error("could not keep the published commands at {path}")]
    Cache {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not start a runtime")]
    Runtime(#[source] io::Error),
    /// Cloud answered `unknown_command`: the entry is gone from the manifest.
    #[error("Ployz Cloud no longer has the command ployz {path}")]
    Gone { path: String },
    /// The commands were read from one Cloud and the credential acts in another.
    #[error(
        "the published commands came from Ployz Cloud at {published}, but ployz acts in {acting}"
    )]
    OtherCloud { published: Shown, acting: Shown },
    #[error("Ployz Cloud at {cloud} did not list its commands within {budget:?}")]
    Slow { cloud: Shown, budget: Duration },
}

impl Coded for PublishError {
    fn code(&self) -> RpcErrorCode {
        match self {
            Self::Unsupported { .. } => RpcErrorCode::Unsupported,
            Self::Unavailable(_) => RpcErrorCode::Unavailable,
            Self::Refused(error) => error.code.clone(),
            Self::Cloud(error) => error.code(),
            Self::Malformed { .. } | Self::Cache { .. } | Self::Runtime(_) => {
                RpcErrorCode::Internal
            }
            Self::Gone { .. } => RpcErrorCode::NotFound,
            Self::OtherCloud { .. } => RpcErrorCode::Conflict,
            Self::Slow { .. } => RpcErrorCode::Unavailable,
        }
    }
}

/// Which Cloud publishes, and where its manifest is kept on this device.
#[derive(Debug, Clone)]
pub struct Setup {
    pub cloud: String,
    /// Whether anything names a Cloud: `PLOYZ_CLOUD_URL`, `PLOYZ_KEY`, or a sign-in.
    /// Without one, a command line that misses never costs a network round trip.
    pub configured: bool,
    pub config: PathBuf,
    dir: PathBuf,
}

/// How long a refresh may hold a command up, every request in it together.
pub const REFRESH_BUDGET: Duration = Duration::from_secs(2);

pub const UNKNOWN_COMMAND: &str = "unknown_command";
const FEATURE_UNAVAILABLE: &str = "feature_unavailable";

impl Setup {
    /// The Cloud the credential acts in, as [`cloud::account::named_cloud`] picks it from
    /// `PLOYZ_KEY`, `cloud` (`PLOYZ_CLOUD_URL`) and the sign-in beside `config`.
    #[must_use]
    pub fn beside(config: &Path, cloud: Option<String>) -> Self {
        let store = CredentialStore::beside(config);
        let token = cloud::account::acts_with_token();
        let agent = crate::agent_login::acting()
            .then(|| store.agent_login().ok().flatten())
            .flatten();
        let named = match agent {
            Some(login) => Some(login.cloud),
            None => cloud::account::named_cloud(&store, token, cloud)
                .ok()
                .flatten(),
        };
        let configured = named.is_some() || token;
        Self {
            cloud: named.unwrap_or_else(|| CloudOrigin::default_cloud().into_string()),
            configured,
            config: config.to_path_buf(),
            dir: crate::config_dir::ConfigDir::new(config).published(),
        }
    }

    /// The same setup for a credential that acts in `cloud`, whatever the environment
    /// and the sign-in name.
    #[must_use]
    pub fn in_cloud(self, cloud: &str) -> Self {
        Self {
            cloud: cloud.to_owned(),
            configured: true,
            ..self
        }
    }

    /// The credential for the Cloud, if the process has one.
    ///
    /// # Errors
    ///
    /// Returns a sign-in that exists but cannot be used; signed out is `None`.
    pub async fn credential(&self) -> Result<Option<Credential>, LoginError> {
        match cloud::account::from_env(&CredentialStore::beside(&self.config)).await {
            Ok(credential) => Ok(Some(credential)),
            Err(LoginError::SignedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Refresh on a runtime of its own, for the parse path that has none yet. Fails
    /// are the caller's to ignore: the cache, or the compiled tree, still answers.
    ///
    /// # Errors
    ///
    /// Returns what [`Setup::refresh`] does. A credential that cannot be used counts as
    /// none.
    pub fn refresh_now(&self) -> Result<Published, PublishError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PublishError::Runtime)?;
        runtime.block_on(self.refresh(async { self.credential().await.ok().flatten() }))
    }

    /// The setup the process environment names, as `cli::command()` reads it before
    /// any argument is parsed.
    pub fn from_env() -> Self {
        use crate::env;
        let config = std::env::var(env::CONFIG)
            .ok()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(crate::context::default_config_path);
        Self::beside(
            &crate::context::expand_home(Path::new(&config)),
            CloudOrigin::named_by_env(),
        )
    }

    /// Refuse to run a command read from this Cloud with a credential for another.
    ///
    /// # Errors
    ///
    /// Returns [`PublishError::OtherCloud`] when they differ.
    pub fn acts_with(&self, credential: &Credential) -> Result<(), PublishError> {
        if credential.cloud() == self.cloud {
            return Ok(());
        }
        Err(PublishError::OtherCloud {
            published: CloudOrigin::new(&self.cloud).shown(),
            acting: CloudOrigin::new(credential.cloud()).shown(),
        })
    }

    fn path(&self) -> PathBuf {
        let hash = Sha256::digest(self.cloud.as_bytes());
        self.dir.join(format!("{}.json", hex(&hash)))
    }

    /// The manifest kept from the last refresh, if any; never the network.
    #[must_use]
    pub fn cached(&self) -> Option<Published> {
        let bytes = std::fs::read(self.path()).ok()?;
        let cached: wire::Cached = serde_json::from_slice(&bytes).ok()?;
        (cached.cloud == self.cloud).then(|| Published::from_wire(cached.manifest))
    }

    fn keep(&self, manifest: &wire::Manifest) -> Result<(), PublishError> {
        let path = self.path();
        let failed = |source| PublishError::Cache {
            path: path.clone(),
            source,
        };
        let cached = wire::Cached {
            cloud: self.cloud.clone(),
            manifest: manifest.clone(),
        };
        let contents = serde_json::to_vec_pretty(&cached).map_err(|error| failed(error.into()))?;
        crate::atomic_file::replace(&path, &contents, crate::atomic_file::OWNER_ONLY)
            .map_err(|error| failed(error.into()))
    }

    /// Forget one entry Cloud said it no longer has, so `--help` stops showing it.
    pub fn evict(&self, name: &str) {
        let Ok(bytes) = std::fs::read(self.path()) else {
            return;
        };
        let Ok(mut cached) = serde_json::from_slice::<wire::Cached>(&bytes) else {
            return;
        };
        cached.manifest.commands.retain(|entry| entry.name != name);
        let _ = self.keep(&cached.manifest);
    }

    /// Fetch the manifest, within [`REFRESH_BUDGET`], and keep it. Unsigned first,
    /// then with `credential` when Cloud asks for one and `credential` is for this
    /// Cloud. `credential` is resolved only then, inside the budget, since resolving one
    /// can mean asking Cloud about a pending sign-in. A cached revision is sent so an
    /// unchanged manifest costs no body.
    ///
    /// # Errors
    ///
    /// Returns [`PublishError::Unsupported`] for a Cloud without the route,
    /// [`PublishError::Unavailable`] when Cloud refuses the feature,
    /// [`PublishError::Slow`] past the budget, and the transport or cache failure
    /// otherwise.
    pub async fn refresh(
        &self,
        credential: impl Future<Output = Option<Credential>>,
    ) -> Result<Published, PublishError> {
        tokio::time::timeout(REFRESH_BUDGET, self.fetch(credential))
            .await
            .unwrap_or_else(|_| {
                Err(PublishError::Slow {
                    cloud: CloudOrigin::new(&self.cloud).shown(),
                    budget: REFRESH_BUDGET,
                })
            })
    }

    async fn fetch(
        &self,
        credential: impl Future<Output = Option<Credential>>,
    ) -> Result<Published, PublishError> {
        let cached = self.cached();
        let url = format!("{}/api/cli/manifest", self.cloud);
        let client = crate::cloud::http::client()?;
        let send = |credential: Option<&Credential>| {
            let mut request = client.get(&url);
            if let Some(credential) = credential {
                request = request.bearer_auth(credential.bearer());
            }
            if let Some(cached) = &cached {
                request = request.header("if-none-match", format!("\"{}\"", cached.revision));
            }
            request.send()
        };
        let mut response = send(None)
            .await
            .map_err(|error| cloud::login::unreachable(&self.cloud, error))?;
        let mut refused = LoginError::TokenRefused;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) && let Some(credential) = credential
            .await
            .filter(|credential| credential.cloud() == self.cloud)
        {
            refused = credential.token_refused();
            response = send(Some(&credential))
                .await
                .map_err(|error| cloud::login::unreachable(&self.cloud, error))?;
        }
        let status = response.status();
        cloud::http::notice_revision(&response);
        let bytes = response
            .bytes()
            .await
            .map_err(|error| cloud::login::unreachable(&self.cloud, error))?;
        if status == StatusCode::NOT_MODIFIED
            && let Some(cached) = cached
        {
            return Ok(cached);
        }
        if !status.is_success() {
            if let Some(refused) = cloud::account::refusal(&bytes) {
                return Err(match refused.code.as_str() {
                    FEATURE_UNAVAILABLE => PublishError::Unavailable(refused.message),
                    _ => PublishError::Refused(refused),
                });
            }
            return Err(match status {
                StatusCode::NOT_FOUND => PublishError::Unsupported {
                    cloud: CloudOrigin::new(&self.cloud).shown(),
                },
                StatusCode::UNAUTHORIZED => refused.into(),
                status => LoginError::Status {
                    status: status.as_u16(),
                    body: String::from_utf8_lossy(&bytes).into_owned(),
                }
                .into(),
            });
        }
        let manifest: wire::Manifest =
            serde_json::from_slice(&bytes).map_err(|error| PublishError::Malformed {
                cloud: CloudOrigin::new(&self.cloud).shown(),
                reason: error.to_string(),
            })?;
        if manifest.format != MANIFEST_FORMAT {
            return Err(PublishError::Malformed {
                cloud: CloudOrigin::new(&self.cloud).shown(),
                reason: format!(
                    "manifest format {} is not {}",
                    manifest.format, MANIFEST_FORMAT
                ),
            });
        }
        self.keep(&manifest)?;
        Ok(Published::from_wire(manifest))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Published {
    /// The manifest from JSON text, as a test holds it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn parse(json: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(json).map(Self::from_wire)
    }

    fn from_wire(manifest: wire::Manifest) -> Self {
        let compiled: BTreeSet<String> = ployz_agent_tools::catalog(&[])
            .into_iter()
            .map(|def| def.name)
            .collect();
        let mut seen = BTreeSet::new();
        let commands = manifest
            .commands
            .into_iter()
            .filter(|entry| !compiled.contains(entry.name.as_str()))
            .filter_map(PublishedCommand::from_wire)
            .filter(|command| seen.insert(command.name.clone()))
            .collect();
        Self {
            commands,
            revision: manifest.revision,
        }
    }

    #[must_use]
    pub fn find(&self, path: &str) -> Option<&PublishedCommand> {
        self.commands.iter().find(|command| command.path() == path)
    }
}

impl PublishedCommand {
    /// The noun path as `dispatch` names it, `server upgrade-policy show`.
    #[must_use]
    pub fn path(&self) -> String {
        self.path.join(" ")
    }

    #[must_use]
    pub fn asks(&self) -> bool {
        matches!(self.effect, Effect::Write { ask: true, .. })
    }

    #[must_use]
    pub fn removes(&self) -> bool {
        matches!(self.effect, Effect::Write { removes: true, .. })
    }

    #[must_use]
    pub fn tool(&self) -> ployz_agent_tools::PublishedCommand {
        ployz_agent_tools::PublishedCommand {
            name: self.name.clone(),
            title: self.title.clone(),
            about: self.about.clone(),
            input: self.input.clone(),
            output: self.output.clone(),
            writes: self.effect != Effect::Read,
            asks: self.asks(),
            removes: self.removes(),
            idempotent: self.idempotent,
            open_world: self.open_world,
        }
    }

    fn from_wire(entry: wire::Entry) -> Option<Self> {
        if !tool_name(&entry.name)
            || entry.path.is_empty()
            || !entry.path.iter().all(|segment| noun(segment))
        {
            return None;
        }
        let args = args(&entry.input, &entry.positional)?;
        let effect = match entry.kind {
            wire::Kind::Read => Effect::Read,
            wire::Kind::Unrecognized => return None,
            wire::Kind::Write => {
                let ask = matches!(entry.gate, wire::Gate::Ask | wire::Gate::Unrecognized);
                Effect::Write {
                    ask,
                    removes: entry.removes.unwrap_or(ask),
                }
            }
        };
        Some(Self {
            name: entry.name,
            path: entry.path,
            about: entry.about,
            title: entry.title,
            examples: entry.examples,
            effect,
            idempotent: entry.idempotent.unwrap_or(effect == Effect::Read),
            open_world: entry.open_world.unwrap_or(false),
            requires: entry.requires,
            agents: entry.agents,
            args,
            input: entry.input,
            output: entry.output,
            render: match entry.render {
                wire::Render::Table => Render::Table,
                wire::Render::Record | wire::Render::Unrecognized => Render::Record,
                wire::Render::Message => Render::Message,
            },
        })
    }
}

fn tool_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_')
}

fn noun(segment: &str) -> bool {
    let mut chars = segment.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
}

/// The input schema's properties as arguments, in schema order. `None` when a property
/// is outside the flat subset or a positional names no property.
fn args(input: &Value, positional: &[String]) -> Option<Vec<PublishedArg>> {
    let properties = input.get("properties")?.as_object()?;
    let required: BTreeSet<&str> = input
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !positional.iter().all(|name| properties.contains_key(name)) {
        return None;
    }
    let mut args = Vec::new();
    for (name, schema) in properties {
        if !tool_name(name) {
            return None;
        }
        args.push(PublishedArg {
            kind: kind(schema)?,
            required: required.contains(name.as_str()),
            positional: positional.contains(name),
            help: schema
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            name: name.clone(),
        });
    }
    let (mut positionals, named): (Vec<_>, Vec<_>) =
        args.into_iter().partition(|arg| arg.positional);
    positionals.sort_by_key(|arg| positional.iter().position(|name| *name == arg.name));
    positionals.extend(named);
    Some(positionals)
}

fn kind(schema: &Value) -> Option<ArgKind> {
    let choices = schema.get("enum").and_then(Value::as_array);
    match schema.get("type")?.as_str()? {
        "string" => Some(match choices {
            Some(choices) => ArgKind::Choice(
                choices
                    .iter()
                    .map(|choice| choice.as_str().map(ToOwned::to_owned))
                    .collect::<Option<_>>()?,
            ),
            None => ArgKind::Text,
        }),
        "integer" => Some(ArgKind::Integer),
        "boolean" => Some(ArgKind::Boolean),
        "array" => {
            (schema.get("items")?.get("type")?.as_str()? == "string").then_some(ArgKind::Texts)
        }
        _ => None,
    }
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../../../ployz/tests/fixtures/published-manifest.json");

    fn manifest() -> wire::Manifest {
        serde_json::from_slice(FIXTURE).unwrap()
    }

    fn setup(home: &Path, cloud: &str) -> Setup {
        Setup::beside(&home.join("config.yaml"), Some(cloud.to_owned()))
    }

    fn names(published: &Published) -> Vec<&str> {
        published
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect()
    }

    #[test]
    fn a_manifest_with_values_from_a_newer_cloud_keeps_every_other_command() {
        let mut raw: serde_json::Value = serde_json::from_slice(FIXTURE).unwrap();
        let commands = raw["commands"].as_array_mut().unwrap();
        let total = commands.len();
        // An unknown gate asks only on a write, so the gated entry is one.
        let gate_at = (1..total)
            .find(|&at| commands[at]["kind"] == "write")
            .expect("the fixture has a write after its first entry");
        let render_at = (1..total).find(|&at| at != gate_at).unwrap();
        commands[0]["kind"] = "future_kind".into();
        commands[gate_at]["gate"] = "future_gate".into();
        commands[render_at]["render"] = "future_render".into();
        let (hidden, gated, rendered) = (
            commands[0]["name"].as_str().unwrap().to_owned(),
            commands[gate_at]["name"].as_str().unwrap().to_owned(),
            commands[render_at]["name"].as_str().unwrap().to_owned(),
        );
        let manifest: wire::Manifest = serde_json::from_value(raw).unwrap();
        let published = Published::from_wire(manifest);
        assert_eq!(published.commands.len(), total - 1);
        assert!(!names(&published).contains(&hidden.as_str()));
        let named = |name: &str| {
            published
                .commands
                .iter()
                .find(|command| command.name == name)
                .unwrap()
        };
        assert!(matches!(
            named(&gated).effect,
            Effect::Write { ask: true, .. }
        ));
        assert!(matches!(named(&rendered).render, Render::Record));
    }

    #[test]
    fn a_kept_manifest_reads_back_with_every_entry_and_its_revision() {
        let home = tempfile::tempdir().unwrap();
        let setup = setup(home.path(), "https://cloud.test");
        assert!(setup.cached().is_none(), "nothing before the first keep");
        let manifest = manifest();
        setup.keep(&manifest).unwrap();
        let cached = setup.cached().expect("the kept manifest");
        assert_eq!(cached.revision, manifest.revision);
        assert_eq!(
            names(&cached),
            manifest
                .commands
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_entry_without_removes_takes_it_from_the_gate() {
        let mut manifest = manifest();
        for entry in &mut manifest.commands {
            entry.removes = None;
        }
        let published = Published::from_wire(manifest);
        assert!(published.commands.iter().any(|command| command.removes()));
        for command in &published.commands {
            assert_eq!(
                command.removes(),
                matches!(command.effect, Effect::Write { ask: true, .. }),
                "{}",
                command.name
            );
        }
    }

    #[test]
    fn an_entry_without_a_title_or_hints_takes_its_hints_from_its_kind() {
        let mut manifest = manifest();
        for entry in &mut manifest.commands {
            entry.title = None;
            entry.idempotent = None;
            entry.open_world = None;
        }
        let published = Published::from_wire(manifest);
        let read = |command: &PublishedCommand| command.effect == Effect::Read;
        assert!(published.commands.iter().any(read));
        assert!(!published.commands.iter().all(read));
        for command in &published.commands {
            assert_eq!(command.title, None, "{}", command.name);
            assert_eq!(command.idempotent, read(command), "{}", command.name);
            assert!(!command.open_world, "{}", command.name);
        }
    }

    #[test]
    fn an_entry_keeps_the_title_and_hints_cloud_gave() {
        let manifest = manifest();
        let given: Vec<_> = manifest
            .commands
            .iter()
            .filter(|entry| entry.title.is_some())
            .map(|entry| {
                let hints = (entry.idempotent.unwrap(), entry.open_world.unwrap());
                (entry.name.clone(), entry.title.clone(), hints)
            })
            .collect();
        assert!(
            given.iter().any(|(_, _, (_, open_world))| *open_world),
            "the fixture gives a hint unlike the fallback"
        );
        let published = Published::from_wire(manifest);
        for (name, title, (idempotent, open_world)) in given {
            let command = published
                .commands
                .iter()
                .find(|command| command.name == name)
                .unwrap();
            assert_eq!(command.title, title, "{name}");
            assert_eq!(command.idempotent, idempotent, "{name}");
            assert_eq!(command.open_world, open_world, "{name}");
        }
    }

    #[test]
    fn a_cache_file_written_for_another_cloud_never_answers() {
        let home = tempfile::tempdir().unwrap();
        let theirs = setup(home.path(), "https://theirs.test");
        theirs.keep(&manifest()).unwrap();
        let ours = setup(home.path(), "https://ours.test");
        std::fs::copy(theirs.path(), ours.path()).unwrap();
        assert!(
            ours.cached().is_none(),
            "a copied cache names the Cloud it came from"
        );
    }

    #[test]
    fn evict_drops_one_entry_and_keeps_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let setup = setup(home.path(), "https://cloud.test");
        let manifest = manifest();
        setup.keep(&manifest).unwrap();
        let gone = manifest.commands[0].name.clone();
        setup.evict(&gone);
        let cached = setup.cached().unwrap();
        assert!(!names(&cached).contains(&gone.as_str()));
        assert_eq!(cached.commands.len(), manifest.commands.len() - 1);
        assert_eq!(
            cached.revision, manifest.revision,
            "eviction is not a refresh"
        );
    }

    /// A Cloud that refuses every request unsigned, and the headers of each it saw.
    fn refusing_cloud() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (saw, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line.to_ascii_lowercase());
                }
                let _ = saw.send(headers);
                let body = "{}";
                write!(
                    stream,
                    "HTTP/1.1 401 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (url, seen)
    }

    #[tokio::test]
    async fn a_credential_for_another_cloud_is_never_sent_and_never_runs() {
        let home = tempfile::tempdir().unwrap();
        let stored = serde_json::json!({
            "state": "signed_in",
            "cloud": "http://signed-in.test",
            "token": "session-token",
            "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
            "organization": { "id": "o1", "slug": "acme" },
        });
        std::fs::write(home.path().join("cloud.json"), stored.to_string()).unwrap();
        let store = CredentialStore::beside(&home.path().join("config.yaml"));
        let device = || async { cloud::account::credential(&store, None, None).await.ok() };
        let (url, seen) = refusing_cloud();
        let elsewhere = setup(tempfile::tempdir().unwrap().path(), &url);

        assert!(elsewhere.refresh(device()).await.is_err());
        let requests: Vec<String> = seen.try_iter().collect();
        assert_eq!(requests.len(), 1, "no signed retry: {requests:?}");
        assert!(!requests[0].contains("authorization:"), "{}", requests[0]);
        let device = device().await.unwrap();
        assert!(matches!(
            elsewhere.acts_with(&device),
            Err(PublishError::OtherCloud { .. })
        ));
    }

    #[test]
    fn evict_on_a_missing_cache_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let setup = setup(home.path(), "https://cloud.test");
        setup.evict("anything");
        assert!(!setup.dir.exists());
    }
}
