//! Where staged changes to an Environment wait for a Deploy: one [`Patch`] per Environment.
//! Signed in to Ployz Cloud, it is Cloud's inbox, which the dashboard shares; otherwise a
//! file beside the config, one directory per Cluster. Every edit saves at once, so another
//! command, a teammate or an agent sees it.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use std::sync::Arc;

use ployz_core::authority::{CommitSha, RepositoryName, ServiceSource};
use ployz_core::patch::{Patch, PatchError};
use ployz_core::{Namespace, RpcErrorCode, SealingPublicKey, ServiceName};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::atomic_file::{self, OWNER_ONLY};
use crate::cloud::account::{Credential, StoreCallError, refusable, refusable_operation};
use crate::config_dir::ConfigDir;

/// Where this client keeps staged changes.
#[derive(Clone, Debug)]
pub enum Staging {
    Files(PatchFiles),
    Inbox(Inbox),
}

/// An Organization's staged changes in Ployz Cloud. An agent's edit is left there as a
/// proposal a person stages, never staged itself.
#[derive(Clone)]
pub struct Inbox {
    credential: Arc<Credential>,
    proposes: bool,
}

impl std::fmt::Debug for Inbox {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Inbox")
            .field("proposes", &self.proposes)
            .finish_non_exhaustive()
    }
}

/// How many times an edit is landed again on a draft someone else saved meanwhile.
const SAVE_ATTEMPTS: usize = 5;

/// An Environment's staging as Cloud answers it.
#[derive(Deserialize)]
struct Saved {
    namespace: Namespace,
    patch: Value,
    revision: u64,
    #[serde(default)]
    sources: BTreeMap<ServiceName, ServiceSource>,
}

#[derive(Deserialize)]
struct Connected {
    repositories: Vec<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    repository: String,
    #[serde(default)]
    repository_id: Option<u64>,
}

/// How shipping a Service's newest code goes in Ployz Cloud.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Ship {
    pub state: ShipState,
    #[serde(default)]
    pub commit: Option<CommitSha>,
    /// Why it didn't go live, or what to know though it did.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipState {
    Waiting,
    Building,
    Live,
    /// The Servers already ran the branch's newest commit.
    Unchanged,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct Listed {
    staged: Vec<Saved>,
}

/// The Patch files of one Cluster: `<namespace>.json`, each written whole under a lock.
#[derive(Clone, Debug)]
pub struct PatchFiles {
    dir: PathBuf,
}

#[derive(Debug, Error)]
pub enum StagingError {
    #[error("Couldn't read or save the changes staged in {path}.")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} isn't a Patch Ployz can read.")]
    Unreadable {
        path: PathBuf,
        #[source]
        source: PatchError,
    },
    #[error("{path} holds changes for {found}, not {namespace}.")]
    Foreign {
        path: PathBuf,
        namespace: Namespace,
        found: Namespace,
    },
    #[error("Ployz Cloud didn't read or save the changes staged in {namespace}.")]
    Cloud {
        namespace: String,
        code: RpcErrorCode,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("Ployz Cloud holds changes staged in {namespace} that this CLI can't read.")]
    CloudUnreadable {
        namespace: Namespace,
        #[source]
        source: PatchError,
    },
    #[error("Ployz Cloud didn't say how {service}'s build goes.")]
    Ship {
        service: ServiceName,
        code: RpcErrorCode,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("Others kept saving {namespace}'s staged changes, so this edit wasn't saved.")]
    Contended { namespace: Namespace },
}

fn coded(error: StoreCallError) -> (RpcErrorCode, Box<dyn std::error::Error + Send + Sync>) {
    match error {
        StoreCallError::Refused(refused) => (refused.code.clone(), Box::new(refused)),
        StoreCallError::Cloud(failed) => (RpcErrorCode::Unavailable, Box::new(failed)),
        StoreCallError::Stopped(stopped) => (RpcErrorCode::Internal, Box::new(stopped)),
    }
}

impl StagingError {
    fn cloud(namespace: impl std::fmt::Display, error: StoreCallError) -> Self {
        let (code, source) = coded(error);
        Self::Cloud {
            namespace: namespace.to_string(),
            code,
            source,
        }
    }
}

impl crate::coded::Coded for StagingError {
    fn code(&self) -> ployz_core::RpcErrorCode {
        match self {
            Self::Io { .. } => RpcErrorCode::Unavailable,
            Self::Unreadable { .. }
            | Self::Foreign { .. }
            | Self::CloudUnreadable { .. }
            | Self::Contended { .. } => RpcErrorCode::Conflict,
            Self::Cloud { code, .. } | Self::Ship { code, .. } => code.clone(),
        }
    }

    fn evidence(&self) -> Option<serde_json::Value> {
        match self {
            Self::Io { path, .. } | Self::Unreadable { path, .. } | Self::Foreign { path, .. } => {
                Some(json!({ "path": path }))
            }
            Self::Cloud { .. }
            | Self::Ship { .. }
            | Self::CloudUnreadable { .. }
            | Self::Contended { .. } => None,
        }
    }
}

impl PatchFiles {
    /// The Patch files for the Cluster whose Sealing Key is `cluster`, beside `config`.
    #[must_use]
    pub fn new(config: &Path, cluster: &SealingPublicKey) -> Self {
        Self {
            dir: ConfigDir::new(config)
                .patches()
                .join(hex::encode(cluster.as_bytes())),
        }
    }

    #[must_use]
    pub fn path(&self, namespace: &Namespace) -> PathBuf {
        self.dir.join(format!("{namespace}.json"))
    }

    fn read(&self, namespace: &Namespace) -> Result<Patch, StagingError> {
        let path = self.path(namespace);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Patch::empty(namespace.clone()));
            }
            Err(source) => return Err(StagingError::Io { path, source }),
        };
        let patch = Patch::from_json(&text).map_err(|source| StagingError::Unreadable {
            path: path.clone(),
            source,
        })?;
        if patch.namespace() != namespace {
            return Err(StagingError::Foreign {
                path,
                namespace: namespace.clone(),
                found: patch.namespace().clone(),
            });
        }
        Ok(patch)
    }

    /// Save `patch` whole. An empty one stays: it is an Environment someone made that
    /// nothing runs in yet.
    fn write(&self, patch: &Patch) -> Result<(), StagingError> {
        let path = self.path(patch.namespace());
        atomic_file::replace(&path, patch.to_json().as_bytes(), OWNER_ONLY).map_err(|source| {
            StagingError::Io {
                path,
                source: source.into(),
            }
        })
    }

    fn remove(&self, namespace: &Namespace) -> Result<bool, StagingError> {
        let path = self.path(namespace);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(StagingError::Io { path, source }),
        }
    }

    /// Hold this Environment's lock until the returned file drops, so two commands staging
    /// at once each land their edit on the other's.
    fn lock(&self, namespace: &Namespace) -> Result<File, StagingError> {
        let path = self.dir.join(format!("{namespace}.lock"));
        let io = |source| StagingError::Io {
            path: path.clone(),
            source,
        };
        fs::create_dir_all(&self.dir).map_err(io)?;
        // Owner only, like the Patches inside, which carry Sealed values' ciphertext.
        for dir in [Some(self.dir.as_path()), self.dir.parent()]
            .into_iter()
            .flatten()
        {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(io)?;
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(OWNER_ONLY)
            .open(&path)
            .map_err(io)?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
            .map_err(|error| io(error.into()))?;
        Ok(lock)
    }

    fn drafts(&self) -> Result<Vec<Patch>, StagingError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(StagingError::Io {
                    path: self.dir.clone(),
                    source,
                });
            }
        };
        let mut patches = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(namespace) = (name.to_str())
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|name| Namespace::parse(name).ok())
            else {
                continue;
            };
            patches.push(self.read(&namespace)?);
        }
        patches.sort_by(|left, right| left.namespace().cmp(right.namespace()));
        Ok(patches)
    }
}

impl Inbox {
    /// The inbox `credential` reaches. `agent` says an agent acts, which only proposes.
    #[must_use]
    pub fn new(credential: Credential, agent: bool) -> Self {
        Self {
            credential: Arc::new(credential),
            proposes: agent,
        }
    }

    async fn saved(&self, namespace: &Namespace) -> Result<Saved, StagingError> {
        refusable(
            &self.credential,
            Method::GET,
            &format!("drafts/{namespace}"),
            None,
        )
        .await
        .map_err(|error| StagingError::cloud(namespace, error))
    }

    async fn read(&self, namespace: &Namespace) -> Result<(Patch, u64), StagingError> {
        let saved = self.saved(namespace).await?;
        Ok((parsed(namespace, &saved)?, saved.revision))
    }

    async fn update<E: From<StagingError>>(
        &self,
        namespace: &Namespace,
        mut edit: impl FnMut(&mut Patch) -> Result<(), E>,
    ) -> Result<Patch, E> {
        if self.proposes {
            let mut proposal = Patch::empty(namespace.clone());
            edit(&mut proposal)?;
            if !proposal.is_empty() {
                let body = json!({ "patch": proposal, "title": "Proposed from ployz" });
                refusable::<Value>(
                    &self.credential,
                    Method::POST,
                    &format!("drafts/{namespace}/proposals"),
                    Some(&body),
                )
                .await
                .map_err(|error| StagingError::cloud(namespace, error))?;
            }
            return Ok(proposal);
        }
        let (mut saved, mut revision) = self.read(namespace).await?;
        for _ in 0..SAVE_ATTEMPTS {
            let mut patch = saved.clone();
            edit(&mut patch)?;
            if patch == saved {
                return Ok(patch);
            }
            let body = json!({ "patch": patch, "revision": revision });
            let path = format!("drafts/{namespace}");
            match refusable::<Saved>(&self.credential, Method::POST, &path, Some(&body)).await {
                Ok(_) => return Ok(patch),
                // Someone saved since the read: land the edit again on what they saved.
                Err(StoreCallError::Refused(refused)) if refused.code == RpcErrorCode::Conflict => {
                    let current: Saved =
                        serde_json::from_value(refused.details.clone()).map_err(|_| {
                            StagingError::cloud(namespace, StoreCallError::Refused(refused))
                        })?;
                    saved = parsed(namespace, &current)?;
                    revision = current.revision;
                }
                Err(error) => return Err(StagingError::cloud(namespace, error).into()),
            }
        }
        Err(StagingError::Contended {
            namespace: namespace.clone(),
        }
        .into())
    }

    async fn discard(&self, namespace: &Namespace) -> Result<bool, StagingError> {
        let (saved, revision) = self.read(namespace).await?;
        if saved.is_empty() {
            return Ok(false);
        }
        refusable::<Value>(
            &self.credential,
            Method::DELETE,
            &format!("drafts/{namespace}?revision={revision}"),
            None,
        )
        .await
        .map_err(|error| StagingError::cloud(namespace, error))?;
        Ok(true)
    }

    async fn drafts(&self) -> Result<Vec<Patch>, StagingError> {
        let listed: Listed = refusable(&self.credential, Method::GET, "drafts", None)
            .await
            .map_err(|error| StagingError::cloud("the Organization", error))?;
        (listed.staged.iter())
            .map(|saved| parsed(&saved.namespace, saved))
            .collect()
    }
}

/// The Patch Cloud saved for `namespace`, read as strictly as a file.
fn parsed(namespace: &Namespace, saved: &Saved) -> Result<Patch, StagingError> {
    let patch = Patch::from_json(&saved.patch.to_string()).map_err(|source| {
        StagingError::CloudUnreadable {
            namespace: namespace.clone(),
            source,
        }
    })?;
    if patch.namespace() != namespace {
        return Err(StagingError::CloudUnreadable {
            namespace: namespace.clone(),
            source: PatchError::Fragment,
        });
    }
    Ok(patch)
}

impl Staging {
    /// Whether an edit lands as a proposal for a person, rather than staged.
    #[must_use]
    pub fn proposes(&self) -> bool {
        matches!(self, Self::Inbox(inbox) if inbox.proposes)
    }

    /// Whether the staged changes live in Ployz Cloud, where anyone who can reach the
    /// Organization's drafts may have written them.
    #[must_use]
    pub fn in_cloud(&self) -> bool {
        matches!(self, Self::Inbox(_))
    }

    /// What is staged for `namespace`: an empty Patch when nothing is.
    ///
    /// # Errors
    /// When the staged changes can't be read.
    pub async fn read(&self, namespace: &Namespace) -> Result<Patch, StagingError> {
        match self {
            Self::Files(files) => files.read(namespace),
            Self::Inbox(inbox) => Ok(inbox.read(namespace).await?.0),
        }
    }

    /// The GitHub branch and folder each new Service staged for `namespace` builds from: only
    /// Ployz Cloud stages one.
    ///
    /// # Errors
    /// When the staged changes can't be read.
    pub async fn sources(
        &self,
        namespace: &Namespace,
    ) -> Result<BTreeMap<ServiceName, ServiceSource>, StagingError> {
        match self {
            Self::Files(_) => Ok(BTreeMap::new()),
            Self::Inbox(inbox) => Ok(inbox.saved(namespace).await?.sources),
        }
    }

    /// What GitHub calls each repository the Organization connected. None when Ployz Cloud
    /// doesn't say, as an older one doesn't: a rule then keeps the name it was signed with.
    pub async fn repositories(&self) -> Vec<RepositoryName> {
        let Self::Inbox(inbox) = self else {
            return Vec::new();
        };
        let read = refusable_operation::<Connected>(&inbox.credential, Method::GET, "github", None);
        (read.await.map(|connected| connected.repositories))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|named| {
                Some(RepositoryName {
                    repository_id: named.repository_id?,
                    repository: named.repository,
                })
            })
            .collect()
    }

    /// Ask Ployz Cloud to build and deploy the newest commit of `service`'s branch, or, without
    /// `ask`, how that goes. `None` on staging Ployz Cloud doesn't keep.
    ///
    /// # Errors
    /// When Cloud can't be reached, or refuses.
    pub async fn ship(
        &self,
        namespace: &Namespace,
        service: &ServiceName,
        ask: bool,
    ) -> Result<Option<Ship>, StagingError> {
        let Self::Inbox(inbox) = self else {
            return Ok(None);
        };
        let method = if ask { Method::POST } else { Method::GET };
        let path = format!("ships/{namespace}?service={service}");
        refusable_operation(&inbox.credential, method, &path, None)
            .await
            .map(Some)
            .map_err(|error| {
                let (code, source) = coded(error);
                StagingError::Ship {
                    service: service.clone(),
                    code,
                    source,
                }
            })
    }

    /// Run `edit` on what is staged for `namespace` and save what it leaves, with no other
    /// edit in between. Nothing is saved when `edit` fails or changes nothing.
    ///
    /// # Errors
    /// `edit`'s error, or a [`StagingError`] reading or saving.
    pub async fn update<E: From<StagingError>>(
        &self,
        namespace: &Namespace,
        mut edit: impl FnMut(&mut Patch) -> Result<(), E>,
    ) -> Result<Patch, E> {
        match self {
            Self::Files(files) => {
                let _lock = files.lock(namespace)?;
                let saved = files.read(namespace)?;
                let mut patch = saved.clone();
                edit(&mut patch)?;
                if patch != saved {
                    files.write(&patch)?;
                }
                Ok(patch)
            }
            Self::Inbox(inbox) => inbox.update(namespace, edit).await,
        }
    }

    /// Drop everything staged for `namespace`. `false` when nothing was.
    ///
    /// # Errors
    /// When the staged changes can't be removed.
    pub async fn discard(&self, namespace: &Namespace) -> Result<bool, StagingError> {
        match self {
            Self::Files(files) => {
                let _lock = files.lock(namespace)?;
                files.remove(namespace)
            }
            Self::Inbox(inbox) => inbox.discard(namespace).await,
        }
    }

    /// Forget `namespace`'s staging when nothing is staged there, as after a deploy that
    /// only removed Services: an empty Patch file would keep listing the Environment.
    /// Cloud's inbox never lists an empty draft, so it has nothing to forget. `true` when
    /// a file went.
    ///
    /// # Errors
    /// When the staged changes can't be read or removed.
    pub async fn forget_if_empty(&self, namespace: &Namespace) -> Result<bool, StagingError> {
        match self {
            Self::Files(files) => {
                let _lock = files.lock(namespace)?;
                match files.read(namespace)?.is_empty() {
                    true => files.remove(namespace),
                    false => Ok(false),
                }
            }
            Self::Inbox(_) => Ok(false),
        }
    }

    /// Every Environment with a Patch staged, empty ones included, by Namespace.
    ///
    /// # Errors
    /// When the staged changes can't be listed or one can't be read.
    pub async fn drafts(&self) -> Result<Vec<Patch>, StagingError> {
        match self {
            Self::Files(files) => files.drafts(),
            Self::Inbox(inbox) => inbox.drafts().await,
        }
    }
}

#[cfg(test)]
#[path = "staging_tests.rs"]
mod tests;
