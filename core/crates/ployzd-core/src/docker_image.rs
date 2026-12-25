//! Docker image preparation shared by workloads and managed services.

use std::time::Duration;

use bollard::{Docker, auth::DockerCredentials, errors::Error};
use ployz_core::{PullPolicy, RegistryAuth};

pub(crate) use flight::Flights;

/// What a pull presents to the image's registry.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Credential<'a> {
    /// A caller's own login, or none.
    Auth(Option<&'a RegistryAuth>),
    /// A sealed login, which this Machine opens with its Sealing Key only for a pull it
    /// issues.
    Sealed {
        login: &'a ployz_core::SealedLogin,
        sealing: &'a crate::sealed_env::SealingKeyStore,
        /// The Cluster keeps it for every image of its registry, public ones too, so a pull
        /// it fails is tried once without it.
        kept: bool,
    },
}

impl<'a> Credential<'a> {
    /// What a caller sent, or the login the Cluster keeps for the image's registry when it
    /// sent none.
    pub(crate) fn of(
        login: Option<&'a ployz_core::SealedLogin>,
        auth: Option<&'a RegistryAuth>,
        kept: Option<&'a ployz_core::SealedLogin>,
        sealing: &'a crate::sealed_env::SealingKeyStore,
    ) -> Self {
        match (login, auth, kept) {
            (Some(login), _, _) => Self::Sealed {
                login,
                sealing,
                kept: false,
            },
            (None, None, Some(login)) => Self::Sealed {
                login,
                sealing,
                kept: true,
            },
            (None, auth, _) => Self::Auth(auth),
        }
    }

    /// Whether a pull of `image` that failed with `error` is tried again without a login.
    fn retries_without(self, image: &str, error: &(dyn std::error::Error + 'static)) -> bool {
        let Self::Sealed {
            login, kept: true, ..
        } = self
        else {
            return false;
        };
        tracing::warn!(image, registry = %login.host, error = %ployz_core::error_chain::inline(error), "could not pull with the saved registry login; trying without it");
        true
    }

    /// `self` as a pull of `image` presents it. The only place a sealed login opens, so
    /// only a pull that goes to the registry asks whether this Server may send it there.
    async fn open(
        self,
        docker: &Docker,
        image: &str,
    ) -> Result<Option<RegistryAuth>, crate::docker::Error> {
        match self {
            Self::Auth(auth) => Ok(auth.cloned()),
            Self::Sealed { login, sealing, .. } => {
                open_login(docker, sealing, image, login).await.map(Some)
            }
        }
    }
}

/// How Container creation obtains its image.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ImagePull<'auth> {
    /// Prepare the image as the spec's pull policy asks, with this credential.
    Policy(Credential<'auth>),
    /// A deploy's pull phase already placed the image; creation uses it as is.
    Prepared,
    Pinned(&'auth ployz_core::ImageDigest),
}

/// Make an image the daemon runs for itself present as `policy` asks, pulling with `auth`
/// for a private image. One of Ployz's own images, pulled with no login on a Server with no
/// IPv4 route, comes through ployz.sh: see [`over_ipv6`].
pub(crate) async fn prepare_image(
    docker: &Docker,
    flights: &Flights,
    image: &str,
    policy: PullPolicy,
    auth: Option<&RegistryAuth>,
) -> Result<(), Error> {
    if !pulls(docker, image, policy).await? {
        return Ok(());
    }
    let route = auth
        .is_none()
        .then(|| over_ipv6(image, crate::network::has_ipv4_route))
        .flatten();
    let Some((through, repo, tag)) = route else {
        return pull_image(docker, flights, image, auth).await;
    };
    pull_image(docker, flights, &through, None).await?;
    // The containerd image store finds `repo:…@sha256:…` under any tag of `repo` that holds
    // that digest, so a tag of the pin's own gives it locally as if pulled from ghcr.io.
    // The ployz.sh name stays: it shares the content, and another pull may be tagging it.
    docker
        .tag_image(
            &pulled_name(&through),
            Some(bollard::query_parameters::TagImageOptions {
                repo: Some(repo.to_owned()),
                tag: Some(tag),
            }),
        )
        .await
}

/// Make `image` present as `policy` asks, and present `credential` only to a pull that
/// decision issues: an image held here, or one `Never` leaves, opens no login. Answers
/// whether it pulled.
///
/// # Errors
///
/// Returns [`crate::docker::Error::ImagePull`] when Docker or the pull fails, and the
/// login's refusal when a pull is issued that it can't open for.
pub(crate) async fn prepare(
    docker: &Docker,
    flights: &Flights,
    image: &str,
    policy: PullPolicy,
    credential: Credential<'_>,
) -> Result<bool, crate::docker::Error> {
    let pulls = pulls(docker, image, policy)
        .await
        .map_err(crate::docker::Error::ImagePull)?;
    if pulls {
        pull_with(docker, flights, image, credential).await?;
    }
    Ok(pulls)
}

/// Pull `image` from its registry, presenting `credential`, which opens only now that the
/// pull is issued.
///
/// # Errors
///
/// Returns the login's refusal, or [`crate::docker::Error::ImagePull`] when the pull fails.
/// A kept login's own failure is the one returned when the pull without it fails too.
pub(crate) async fn pull_with(
    docker: &Docker,
    flights: &Flights,
    image: &str,
    credential: Credential<'_>,
) -> Result<(), crate::docker::Error> {
    let presented = async {
        let auth = credential.open(docker, image).await?;
        pull_image(docker, flights, image, auth.as_ref())
            .await
            .map_err(crate::docker::Error::ImagePull)
    };
    match presented.await {
        Err(error) if credential.retries_without(image, &error) => {
            pull_image(docker, flights, image, None)
                .await
                .map_err(|_| error)
        }
        done => done,
    }
}

/// Whether `policy` pulls `image`: always under `Always`, never under `Never`, and under
/// `Missing` only when Docker doesn't hold it.
async fn pulls(docker: &Docker, image: &str, policy: PullPolicy) -> Result<bool, Error> {
    match policy {
        PullPolicy::Always => Ok(true),
        PullPolicy::Never => Ok(false),
        PullPolicy::Missing => match docker.inspect_image(image).await {
            Ok(_) => Ok(false),
            Err(error) if is_not_found(&error) => Ok(true),
            Err(error) => Err(error),
        },
    }
}

/// ghcr.io has no IPv6 address, so on a Server with no IPv4 route the images this daemon
/// pins from it are pulled from ployz.sh, which passes exactly these through over IPv6 and
/// keeps no copy; Docker still checks each against its pinned digest. Every other image, and
/// every image on a Server with an IPv4 route, comes straight from its registry. Returns the
/// ployz.sh reference, and the repository and the tag only this pin uses that it's kept under.
/// A workload naming the same pin still pulls direct: only the daemon's own starts route here.
fn over_ipv6(image: &str, ipv4_route: impl FnOnce() -> bool) -> Option<(String, &str, String)> {
    const PINNED: [&str; 2] = [
        crate::images::COLLECTOR.as_str(),
        crate::docker::UNREGISTRY_IMAGE.as_str(),
    ];
    let path = image
        .strip_prefix("ghcr.io/")
        .filter(|_| PINNED.contains(&image))?;
    let hex = ployz_core::ImageRef::new(image)
        .digest?
        .strip_prefix("sha256:")?;
    (!ipv4_route()).then(|| {
        (
            format!("ployz.sh/{path}"),
            ployz_core::image_repository(image),
            format!("ployz-pin-{hex}"),
        )
    })
}

/// Pull `image` from the registry it names. A reference that names a digest is pulled by
/// the digest alone, `repo:tag@sha256:…` as `repo@sha256:…`, so the pull writes no tag.
async fn pull_image(
    docker: &Docker,
    flights: &Flights,
    image: &str,
    auth: Option<&RegistryAuth>,
) -> Result<(), Error> {
    let mut any_pull_moved = flights.any_pull_moved();
    let (_flight, mut pulled) = flights.join(docker, pulled_name(image), auth);
    let mut away = crate::progress::Away::begin();
    loop {
        let state = pulled.borrow_and_update().clone();
        if let Some(phase) = state.phase {
            crate::progress::phase(phase);
        }
        if state.on_registry {
            away.left();
        } else {
            away.arrived();
        }
        if let Some(outcome) = state.outcome {
            drop(away);
            crate::progress::moved();
            return outcome.map_err(|error| flight::lossy_copy(&error));
        }
        next_change(&mut pulled, &mut any_pull_moved).await?;
    }
}

async fn next_change(
    pulled: &mut tokio::sync::watch::Receiver<flight::Pulled>,
    any_pull_moved: &mut tokio::sync::watch::Receiver<u64>,
) -> Result<(), Error> {
    loop {
        tokio::select! {
            changed = pulled.changed() => {
                return changed.map_err(|_| Error::DockerStreamError {
                    error: "the image pull stopped before it finished".into(),
                });
            }
            Ok(()) = any_pull_moved.changed() => {
                if pulled.borrow().on_registry {
                    crate::progress::moved();
                }
            }
        }
    }
}

mod flight {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    };

    use bollard::{Docker, errors::Error, query_parameters::CreateImageOptionsBuilder};
    use futures_util::TryStreamExt;
    use ployz_core::RegistryAuth;
    use tokio::sync::watch;
    use tracing::Instrument as _;

    use super::Downloads;

    #[derive(Clone)]
    pub(super) struct Pulled {
        pub(super) phase: Option<ployz_core::ServerPhase>,
        pub(super) on_registry: bool,
        pub(super) outcome: Option<Result<(), Arc<Error>>>,
    }

    pub(super) struct Flight {
        id: u64,
        key: Key,
        task: tokio::task::AbortHandle,
        flights: Flights,
    }

    impl Drop for Flight {
        fn drop(&mut self) {
            self.task.abort();
            let mut flights = self.flights.lock();
            if flights
                .running
                .get(&self.key)
                .is_some_and(|(id, ..)| *id == self.id)
            {
                flights.running.remove(&self.key);
            }
        }
    }

    type Key = (String, Option<(Option<String>, String)>);

    #[derive(Clone, Default)]
    pub(crate) struct Flights(Arc<Shared>);

    #[derive(Default)]
    struct Shared {
        table: Mutex<Table>,
        any_pull_moved: watch::Sender<u64>,
    }

    #[derive(Default)]
    struct Table {
        next: u64,
        running: HashMap<Key, (u64, Weak<Flight>, watch::Receiver<Pulled>)>,
    }

    impl Flights {
        fn lock(&self) -> MutexGuard<'_, Table> {
            self.0.table.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub(super) fn any_pull_moved(&self) -> watch::Receiver<u64> {
            self.0.any_pull_moved.subscribe()
        }

        pub(super) fn join(
            &self,
            docker: &Docker,
            name: String,
            auth: Option<&RegistryAuth>,
        ) -> (Arc<Flight>, watch::Receiver<Pulled>) {
            let key: Key = (
                name.clone(),
                auth.map(|auth| (auth.username.clone(), auth.password.clone())),
            );
            let mut flights = self.lock();
            if let Some((_, flight, pulled)) = flights.running.get(&key)
                && pulled.has_changed().is_ok()
                && let Some(flight) = flight.upgrade()
            {
                return (flight, pulled.clone());
            }
            flights.next += 1;
            let id = flights.next;
            let (sender, pulled) = watch::channel(Pulled {
                phase: None,
                on_registry: true,
                outcome: None,
            });
            let docker = docker.clone();
            let auth = auth.cloned();
            let ended = key.clone();
            let table = self.clone();
            let task = tokio::spawn(
                async move {
                    let outcome = pull(
                        &docker,
                        &name,
                        auth.as_ref(),
                        &sender,
                        &table.0.any_pull_moved,
                    )
                    .await;
                    let mut flights = table.lock();
                    if flights
                        .running
                        .get(&ended)
                        .is_some_and(|(running, ..)| *running == id)
                    {
                        flights.running.remove(&ended);
                    }
                    drop(flights);
                    sender.send_modify(|pulled| pulled.outcome = Some(outcome.map_err(Arc::new)));
                }
                .in_current_span(),
            );
            let flight = Arc::new(Flight {
                id,
                key: key.clone(),
                task: task.abort_handle(),
                flights: self.clone(),
            });
            flights
                .running
                .insert(key, (id, Arc::downgrade(&flight), pulled.clone()));
            (flight, pulled)
        }
    }

    async fn pull(
        docker: &Docker,
        name: &str,
        auth: Option<&RegistryAuth>,
        sender: &watch::Sender<Pulled>,
        any_pull_moved: &watch::Sender<u64>,
    ) -> Result<(), Error> {
        let mut downloads = Downloads::default();
        let pull = docker
            .create_image(
                Some(
                    CreateImageOptionsBuilder::default()
                        .from_image(name)
                        .build(),
                ),
                None,
                auth.map(super::credentials),
            )
            .try_for_each(move |event| {
                if let (Some(id), Some(status)) = (&event.id, &event.status) {
                    downloads.saw(id, status);
                }
                sender.send_modify(|pulled| {
                    pulled.phase = Some(downloads.phase());
                    pulled.on_registry = downloads.on_registry();
                });
                any_pull_moved.send_modify(|ticks| *ticks = ticks.wrapping_add(1));
                std::future::ready(Ok(()))
            });
        crate::trace::docker("pull", pull).await
    }

    /// `error`, which can't be cloned, with Docker's advice to sign in on the Server replaced:
    /// no pull reads a login saved there.
    pub(super) fn lossy_copy(error: &Error) -> Error {
        let reworded = |said: &str| said.replace("'docker login'", "'ployz registry login'");
        if let Error::DockerResponseServerError {
            status_code,
            message,
        } = error
        {
            return Error::DockerResponseServerError {
                status_code: *status_code,
                message: reworded(message),
            };
        }
        let error = if let Error::DockerStreamError { error } = error {
            reworded(error)
        } else {
            error.to_string()
        };
        Error::DockerStreamError { error }
    }
}

#[derive(Default)]
pub(crate) struct Downloads {
    announced: std::collections::BTreeSet<String>,
    downloading: std::collections::BTreeSet<String>,
    done: std::collections::BTreeSet<String>,
    downloaded_any: bool,
}

impl Downloads {
    pub(crate) fn saw(&mut self, id: &str, status: &str) {
        match status {
            "Pulling fs layer" | "Waiting" | "Downloading" => {
                self.downloading.insert(id.to_owned());
            }
            "Download complete" | "Extracting" => {
                self.downloading.remove(id);
                self.downloaded_any = true;
            }
            "Pull complete" => {
                self.downloading.remove(id);
                self.done.insert(id.to_owned());
                self.downloaded_any = true;
            }
            "Already exists" => {
                self.downloading.remove(id);
                self.done.insert(id.to_owned());
            }
            _ => return,
        }
        self.announced.insert(id.to_owned());
    }

    fn on_registry(&self) -> bool {
        !(self.downloading.is_empty() && self.downloaded_any)
    }

    pub(crate) fn phase(&self) -> ployz_core::ServerPhase {
        let count = |layers: &std::collections::BTreeSet<String>| {
            u32::try_from(layers.len()).unwrap_or(u32::MAX)
        };
        ployz_core::ServerPhase::Pulling {
            layers_done: count(&self.done),
            layers: count(&self.announced),
        }
    }
}

/// The name a pull of `image` writes: `repo@sha256:…` for a digest, else the tag.
fn pulled_name(image: &str) -> String {
    match ployz_core::ImageRef::new(image).digest {
        Some(digest) => format!("{}@{digest}", ployz_core::image_repository(image)),
        None => tagged(image),
    }
}

/// `image`, a reference with no digest, naming `latest` when it names no tag: Docker pulls
/// every tag of a bare repository.
fn tagged(image: &str) -> String {
    if last_part(image).contains(':') {
        image.to_owned()
    } else {
        format!("{image}:latest")
    }
}

fn last_part(image: &str) -> &str {
    image.rsplit('/').next().unwrap_or(image)
}

#[derive(Debug, thiserror::Error)]
pub enum PrivateRegistry {
    #[error("the image's registry {0} could not be found")]
    Unresolved(String, #[source] std::io::Error),
    #[error("the image's registry {0} answers on a local or private address")]
    Private(String),
}

/// Why this Machine does not run an image under a registry rule.
#[derive(Debug, thiserror::Error)]
pub enum RegistryPull {
    #[error(transparent)]
    Registry(PrivateRegistry),
    #[error("the Service's registry login doesn't open for this image")]
    Login(#[source] Box<crate::docker::Error>),
    #[error("this Server couldn't ask the registry for the image")]
    Inspect(#[source] Error),
    #[error("the registry serves {answered} under that name, not the digest the deploy names")]
    OtherDigest { answered: String },
    #[error("this Server couldn't pull the image from its registry")]
    Pull(#[source] Error),
    #[error("the image this Server holds under that name isn't the one it pulled")]
    Moved,
}

/// Pull `reference`, `repository@digest`, from its registry with `credential`, and answer the
/// ID of the image that pull placed. The registry must answer `digest` for the reference
/// first: whatever this Machine holds under the name, the image a Cloud push placed
/// included, runs only when the registry serves the same content. The pull always asks
/// the registry, and the image it placed must carry the digest it asked for.
pub(crate) async fn pull_pinned(
    docker: &Docker,
    flights: &Flights,
    reference: &str,
    digest: &ployz_core::ImageDigest,
    credential: Credential<'_>,
) -> Result<ployz_core::ImageDigest, RegistryPull> {
    // A hint only: an address this Machine reaches may be public too.
    require_public_registry(reference)
        .await
        .map_err(RegistryPull::Registry)?;
    let presented = async {
        // Every such pull asks the registry, so the login opens here.
        let auth = credential
            .open(docker, reference)
            .await
            .map_err(|error| RegistryPull::Login(Box::new(error)))?;
        pull_answered(docker, flights, reference, digest, auth.as_ref()).await
    };
    match presented.await {
        Err(error) if credential.retries_without(reference, &error) => {
            pull_answered(docker, flights, reference, digest, None)
                .await
                .map_err(|_| error)
        }
        done => done,
    }
}

/// [`pull_pinned`] once, with `auth`.
async fn pull_answered(
    docker: &Docker,
    flights: &Flights,
    reference: &str,
    digest: &ployz_core::ImageDigest,
    auth: Option<&RegistryAuth>,
) -> Result<ployz_core::ImageDigest, RegistryPull> {
    let answered = registry_digest(docker, reference, auth)
        .await
        .map_err(RegistryPull::Inspect)?;
    if answered != digest.as_str() {
        return Err(RegistryPull::OtherDigest { answered });
    }
    pull_image(docker, flights, reference, auth)
        .await
        .map_err(RegistryPull::Pull)?;
    let placed = docker
        .inspect_image(reference)
        .await
        .map_err(RegistryPull::Pull)?;
    let carries = placed.id.as_deref() == Some(digest.as_str())
        || placed
            .repo_digests
            .iter()
            .flatten()
            .any(|named| ployz_core::same_image_name(named, reference));
    if !carries {
        return Err(RegistryPull::Moved);
    }
    placed
        .id
        .and_then(|id| ployz_core::ImageDigest::parse(id).ok())
        .ok_or(RegistryPull::Moved)
}

fn credentials(auth: &RegistryAuth) -> DockerCredentials {
    DockerCredentials {
        username: auth.username.clone(),
        password: Some(auth.password.clone()),
        ..Default::default()
    }
}

/// The digest the registry serves `reference` under, as it answered Docker, or nothing.
async fn registry_digest(
    docker: &Docker,
    reference: &str,
    auth: Option<&RegistryAuth>,
) -> Result<String, Error> {
    let answered = docker
        .inspect_registry_image(reference, auth.map(credentials))
        .await?;
    Ok(answered.descriptor.digest.unwrap_or_default())
}

/// How long a tag's lookup may take, and how long every failed one does.
pub(crate) const RESOLVE_WAIT: Duration = Duration::from_secs(10);

/// The digest `image`, a tag, has on its registry now, asked with `login` alone. Ployz Cloud
/// may ask, so a failure says nothing: its cause goes to this Server's log, and `None` always
/// comes after `wait`, since how soon a registry failed would tell what this Server
/// reached.
pub(crate) async fn resolve(
    docker: &Docker,
    sealing: &crate::sealed_env::SealingKeyStore,
    image: &str,
    login: &ployz_core::SealedLogin,
    wait: Duration,
) -> Option<ployz_core::ImageDigest> {
    let give_up = tokio::time::Instant::now() + wait;
    let asked = async {
        let auth = open_login(docker, sealing, image, login).await?;
        registry_digest(docker, &tagged(image), Some(&auth))
            .await
            .map_err(crate::docker::Error::ImagePull)
    };
    match tokio::time::timeout_at(give_up, asked).await {
        Ok(Ok(answered)) => {
            if let Ok(digest) = ployz_core::ImageDigest::parse(answered) {
                return Some(digest);
            }
            tracing::warn!(image, "the registry gave no digest for the tag");
        }
        Ok(Err(error)) => {
            tracing::warn!(image, error = %ployz_core::error_chain::inline(&error), "could not look up the tag with the saved registry login");
        }
        Err(_) => tracing::warn!(image, "the registry didn't answer the tag's lookup in time"),
    }
    tokio::time::sleep_until(give_up).await;
    None
}

/// Why this Machine does not pull an image with a sealed registry login.
#[derive(Debug, thiserror::Error)]
pub enum LoginRefused {
    #[error(transparent)]
    Uppercase(#[from] ployz_core::UppercaseHost),
    #[error(
        "the registry credentials are for {sealed}, and the image is on {image}. Enter them again for {image}"
    )]
    OtherHost { sealed: String, image: String },
    #[error(
        "Docker on this Server reaches {0} without TLS, so it would send the login in clear text"
    )]
    Insecure(String),
    #[error(
        "Docker on this Server pulls Docker Hub images through a mirror, which would get the login"
    )]
    Mirrored,
    #[error("{0} runs on Ployz, and a registry that does can't have a login")]
    Ployz(String),
    #[error("could not read Docker's registry settings")]
    Unread(#[source] Error),
}

impl LoginRefused {
    /// Unavailable when trying again could go through as things are.
    #[must_use]
    pub const fn rpc_code(&self) -> ployz_core::RpcErrorCode {
        match self {
            Self::Unread(_) => ployz_core::RpcErrorCode::Unavailable,
            Self::Uppercase(_)
            | Self::OtherHost { .. }
            | Self::Insecure(_)
            | Self::Mirrored
            | Self::Ployz(_) => ployz_core::RpcErrorCode::InvalidArgument,
        }
    }
}

/// Refuse a login a person saves now that no pull could present, or that no Server of this
/// Cluster opens.
pub(crate) async fn require_usable(
    docker: &Docker,
    sealing: &crate::sealed_env::SealingKeyStore,
    login: &ployz_core::SealedLogin,
) -> Result<(), crate::docker::Error> {
    sealing.open_login(login)?;
    Ok(require_sent_there_alone(docker, &login.host).await?)
}

/// The login `login` holds, to pull `image` with: only when it was sealed for the host
/// Docker pulls `image` from, which isn't one of Ployz's own names, and Docker sends it to
/// that host alone, over TLS.
async fn open_login(
    docker: &Docker,
    sealing: &crate::sealed_env::SealingKeyStore,
    image: &str,
    login: &ployz_core::SealedLogin,
) -> Result<RegistryAuth, crate::docker::Error> {
    let host = ployz_core::login_host(image).map_err(LoginRefused::from)?;
    if host != login.host {
        return Err(LoginRefused::OtherHost {
            sealed: login.host.clone(),
            image: host.to_owned(),
        }
        .into());
    }
    if ployz_core::is_ployz_host(ployz_core::without_port(host)) {
        return Err(LoginRefused::Ployz(host.to_owned()).into());
    }
    require_sent_there_alone(docker, host).await?;
    Ok(sealing.open_login(login)?)
}

/// Refuse a login for `host` that Docker, as it is set up here, would send to a mirror or
/// in clear text.
async fn require_sent_there_alone(docker: &Docker, host: &str) -> Result<(), LoginRefused> {
    let settings = docker
        .info()
        .await
        .map_err(LoginRefused::Unread)?
        .registry_config
        .unwrap_or_default();
    let index = settings.index_configs.unwrap_or_default();
    if host == ployz_core::DOCKER_HUB {
        let mirrored = index
            .get(host)
            .and_then(|hub| hub.mirrors.as_ref())
            .into_iter()
            .chain(settings.mirrors.as_ref())
            .any(|mirrors| !mirrors.is_empty());
        if mirrored {
            return Err(LoginRefused::Mirrored);
        }
    } else if insecure(host, &index, settings.insecure_registry_cidrs.as_deref()).await {
        return Err(LoginRefused::Insecure(host.to_owned()));
    }
    Ok(())
}

/// Whether Docker reaches registry `host` without TLS, as it decides: the setting it
/// holds under that name, else whether an address the name resolves to is in a range
/// it was told is insecure, `127.0.0.0/8` and `::1/128` by default.
async fn insecure(
    host: &str,
    index: &std::collections::HashMap<String, bollard::models::IndexInfo>,
    ranges: Option<&[String]>,
) -> bool {
    if let Some(secure) = index.get(host).and_then(|setting| setting.secure) {
        return !secure;
    }
    let ranges: Vec<ipnet::IpNet> = ranges
        .unwrap_or_default()
        .iter()
        .filter_map(|range| range.parse().ok())
        .collect();
    // Docker counts a name it can't resolve as secure; then the pull fails on its own.
    let Ok(addresses) = tokio::net::lookup_host(registry_target(host)).await else {
        return false;
    };
    addresses
        .map(|address| address.ip())
        .any(|ip| ranges.iter().any(|range| range.contains(&ip)))
}

/// `registry` as an address to resolve: HTTPS's port when it names none.
fn registry_target(registry: &str) -> String {
    if registry
        .rsplit(']')
        .next()
        .unwrap_or(registry)
        .contains(':')
    {
        registry.to_owned()
    } else {
        format!("{registry}:443")
    }
}

/// Refuse a registry on this Machine or its private networks: reaching one proves
/// nothing about who else can.
async fn require_public_registry(image: &str) -> Result<(), PrivateRegistry> {
    let Some(registry) = ployz_core::image_registry(image) else {
        return Ok(());
    };
    let target = registry_target(registry);
    let mut addresses = tokio::net::lookup_host(&target)
        .await
        .map_err(|error| PrivateRegistry::Unresolved(registry.to_owned(), error))?
        .peekable();
    if addresses.peek().is_none() || addresses.any(|address| !public(address.ip())) {
        return Err(PrivateRegistry::Private(registry.to_owned()));
    }
    Ok(())
}

/// Whether `ip` is an address anyone on the internet reaches. Anything this cannot
/// place there counts as private.
fn public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let [first, second, third, _] = ip.octets();
            // 100.64.0.0/10, the shared range tailnets use.
            let shared = first == 100 && second & 0xc0 == 64;
            // 192.0.0.0/24 for protocol use, and 198.18.0.0/15 for benchmarks.
            let reserved =
                (first, second, third) == (192, 0, 0) || (first == 198 && second & 0xfe == 18);
            // 0.0.0.0/8 is this network; 224.0.0.0/3 is multicast and what follows it.
            !(first == 0
                || first >= 224
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_documentation()
                || shared
                || reserved)
        }
        std::net::IpAddr::V6(ip) => {
            let embedded = |high: u16, low: u16| {
                let [a, b] = high.to_be_bytes();
                let [c, d] = low.to_be_bytes();
                public(std::net::Ipv4Addr::new(a, b, c, d).into())
            };
            match (ip.to_ipv4_mapped(), ip.segments()) {
                (Some(mapped), _) => public(mapped.into()),
                // NAT64 and 6to4 carry the IPv4 address the packet ends up at.
                (None, [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..]) => {
                    embedded(high, low)
                }
                // Every public IPv6 address is in 2000::/3. 2001:db8::/32 and 3fff::/20
                // are for documents.
                (None, [first, second, ..]) => {
                    first & 0xe000 == 0x2000
                        && (first, second) != (0x2001, 0xdb8)
                        && (first, second & 0xf000) != (0x3fff, 0)
                }
            }
        }
    }
}

pub(crate) fn is_not_found(error: &Error) -> bool {
    crate::docker::classify(error) == crate::docker::Status::Absent
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_ployz_images_on_a_server_with_no_ipv4_route_come_through_ployz_sh() {
        let collector = crate::images::COLLECTOR.as_str();
        let (through, repo, tag) = over_ipv6(collector, || false).unwrap();
        assert_eq!(
            through,
            format!("ployz.sh/{}", collector.strip_prefix("ghcr.io/").unwrap())
        );
        assert_eq!(repo, "ghcr.io/getployz/ployz-collector");
        assert!(
            collector.ends_with(tag.strip_prefix("ployz-pin-").unwrap()),
            "{tag}"
        );
        assert_eq!(ployz_core::retained_digest(&format!("{repo}:{tag}")), None);
        assert!(over_ipv6(crate::docker::UNREGISTRY_IMAGE.as_str(), || false).is_some());

        assert_eq!(over_ipv6(collector, || true), None);
        let theirs = format!("ghcr.io/acme/api:1@sha256:{}", "a".repeat(64));
        assert_eq!(
            over_ipv6(&theirs, || panic!("no route check for their image")),
            None
        );
    }
    use std::sync::{Arc, Mutex};

    use axum::{Router, http::StatusCode};
    use tokio::net::TcpListener;

    use base64::Engine as _;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_pull_whose_first_layer_is_cached_still_waits_on_the_registry() {
        use crate::progress::tests::{WINDOW, frames_during, never_answers, probe};

        let work = async move {
            crate::progress::busy(async move {
                let mut away = crate::progress::Away::begin();
                let mut downloads = Downloads::default();
                downloads.saw("a", "Already exists");
                if !downloads.on_registry() {
                    away.arrived();
                }
                std::future::pending::<()>().await;
            })
            .await;
            never_answers()
        };
        let mut stream = crate::progress::serve(
            crate::progress::Pulse::default(),
            probe(true, true),
            true,
            work,
        )
        .into_inner();
        let frames = frames_during(&mut stream, WINDOW * 3).await;
        assert!(frames.is_empty(), "{frames:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pull_waits_on_the_registry_again_once_docker_names_more_to_download() {
        use crate::progress::tests::{
            WINDOW, frames_during, longest_silence, never_answers, probe,
        };
        let quiet = WINDOW * 2;
        let work = async move {
            crate::progress::busy(async move {
                let mut away = crate::progress::Away::begin();
                let mut downloads = Downloads::default();
                for (id, status) in [
                    ("a", "Pulling fs layer"),
                    ("a", "Downloading"),
                    ("a", "Download complete"),
                    ("b", "Pulling fs layer"),
                    ("b", "Download complete"),
                    ("b", "Extracting"),
                    ("c", "Waiting"),
                    ("c", "Pull complete"),
                ] {
                    downloads.saw(id, status);
                    if downloads.on_registry() {
                        away.left();
                    } else {
                        away.arrived();
                    }
                    tokio::time::sleep(quiet).await;
                }
                std::future::pending::<()>().await;
            })
            .await;
            never_answers()
        };
        let mut stream = crate::progress::serve(
            crate::progress::Pulse::default(),
            probe(true, true),
            true,
            work,
        )
        .into_inner();
        let span = quiet * 9;
        let frames = frames_during(&mut stream, span).await;
        let during = |step: u32| -> Vec<_> {
            let start = quiet * step;
            frames
                .iter()
                .filter(|(at, _)| {
                    *at > start + std::time::Duration::from_secs(2) && *at < start + quiet
                })
                .cloned()
                .collect()
        };
        for remote in [0, 1, 3, 6] {
            assert!(during(remote).is_empty(), "step {remote}: {frames:?}");
        }
        for local in [2, 4, 5, 7, 8] {
            let start = quiet * local;
            let span: Vec<_> = frames
                .iter()
                .filter(|(at, _)| *at > start && *at <= start + quiet)
                .map(|(at, work)| (*at - start, work.clone()))
                .collect();
            assert!(
                longest_silence(&span, quiet) < WINDOW,
                "step {local}: {frames:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_unsigned_image_comes_only_from_a_registry_at_a_public_address() {
        for image in [
            "nginx:1.29",
            "library/nginx",
            "8.8.8.8/api:1",
            "[2606:4700::1111]:5000/api",
            "[64:ff9b::808:808]:5000/api",
        ] {
            require_public_registry(image).await.unwrap();
        }
        for image in [
            "127.0.0.1:5000/api:1",
            "10.0.0.5/api:1",
            "192.168.1.5:5000/api@sha256:aa",
            "100.64.0.9/api",
            "169.254.169.254/api",
            "[::1]:5000/api",
            "[fd00::1]:7572/api",
            "[::ffff:10.0.0.5]:5000/api",
            "0.1.2.3/api",
            "192.0.0.8/api",
            "198.18.0.1/api",
            "203.0.113.7/api",
            "240.0.0.1/api",
            "[64:ff9b::a00:5]:5000/api",
            "[64:ff9b:1::a00:5]:5000/api",
            "[2002:a00:5::1]:5000/api",
            "[fec0::1]:5000/api",
            "[ff02::1]:5000/api",
            "[::10.0.0.5]:5000/api",
            "[3fff::1]:5000/api",
        ] {
            assert!(
                matches!(
                    require_public_registry(image).await,
                    Err(PrivateRegistry::Private(_))
                ),
                "{image}"
            );
        }
    }

    /// A fake Docker whose `info` reports `registry` as its registry settings.
    async fn docker_with(registry: serde_json::Value) -> (Docker, tokio::task::JoinHandle<()>) {
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            let registry = registry.clone();
            async move {
                assert!(uri.path().ends_with("/info"), "only info is read: {uri}");
                axum::Json(serde_json::json!({ "RegistryConfig": registry }))
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        (docker, server)
    }

    #[tokio::test]
    async fn a_sealed_login_opens_only_for_its_registry_reached_over_tls() {
        use crate::docker::Error as Refused;
        let cluster = crate::sealed_env::test_support::Cluster::new();
        let store = cluster.store();
        let auth = RegistryAuth {
            username: Some("octocat".into()),
            password: "token".into(),
        };
        let (docker, server) = docker_with(serde_json::json!({
            "InsecureRegistryCIDRs": ["127.0.0.0/8"],
            "IndexConfigs": {
                "docker.io": { "Name": "docker.io", "Secure": true, "Official": true },
                "plain.example:5000": { "Name": "plain.example:5000", "Secure": false },
            },
        }))
        .await;
        let open = |image: &str, host: &str| {
            let (login, image) = (cluster.seal_login(host, &auth), image.to_owned());
            let (docker, store) = (&docker, &store);
            async move { open_login(docker, store, &image, &login).await }
        };
        assert_eq!(
            open("ghcr.io/acme/api@sha256:aa", "ghcr.io").await.unwrap(),
            auth
        );
        assert_eq!(open("acme/api:1", "docker.io").await.unwrap(), auth);
        for (image, host) in [
            ("evil.example/acme/api", "ghcr.io"),
            ("ghcr.io/acme/api", "docker.io"),
            ("acme/api", "ghcr.io"),
        ] {
            let refused = open(image, host).await.unwrap_err();
            assert!(
                matches!(
                    refused,
                    Refused::RegistryLogin(LoginRefused::OtherHost { .. })
                ),
                "{image}: {refused:?}"
            );
        }
        // Ployz Cloud controls where Ployz's own names lead.
        for host in [
            "acme-x7q2.ployz.app",
            "acme.ployz.app:5000",
            "acme.ployz.app.",
        ] {
            let refused = open(&format!("{host}/api"), host).await.unwrap_err();
            assert!(
                matches!(refused, Refused::RegistryLogin(LoginRefused::Ployz(_))),
                "{host}: {refused:?}"
            );
        }
        // Docker reads an uppercase first part as a host, whatever the login says.
        let refused = open("GHCR.io/acme/api", "GHCR.io").await.unwrap_err();
        assert!(
            matches!(refused, Refused::RegistryLogin(LoginRefused::Uppercase(_))),
            "{refused:?}"
        );
        // Docker would send it in clear text: named insecure, or in an insecure range.
        for (image, host) in [
            ("plain.example:5000/api", "plain.example:5000"),
            ("127.0.0.1:5000/api", "127.0.0.1:5000"),
            ("localhost:5000/api", "localhost:5000"),
        ] {
            let refused = open(image, host).await.unwrap_err();
            assert!(
                matches!(refused, Refused::RegistryLogin(LoginRefused::Insecure(_))),
                "{image}: {refused:?}"
            );
        }
        // Sealed to another Cluster, it doesn't open here.
        let other = crate::sealed_env::test_support::Cluster::new().seal_login("ghcr.io", &auth);
        let refused = open_login(&docker, &store, "ghcr.io/acme/api", &other)
            .await
            .unwrap_err();
        assert!(
            matches!(
                refused,
                Refused::Sealed(crate::sealed_env::OpenError::RegistryLogin(_))
            ),
            "{refused:?}"
        );
        server.abort();

        // A mirror would get a Docker Hub login; another registry's still opens.
        let (docker, server) = docker_with(serde_json::json!({
            "Mirrors": ["https://mirror.example/"],
            "IndexConfigs": {
                "docker.io": { "Name": "docker.io", "Mirrors": ["https://mirror.example/"], "Secure": true },
            },
        }))
        .await;
        let hub = cluster.seal_login("docker.io", &auth);
        let refused = open_login(&docker, &store, "acme/api", &hub)
            .await
            .unwrap_err();
        assert!(
            matches!(refused, Refused::RegistryLogin(LoginRefused::Mirrored)),
            "{refused:?}"
        );
        let ghcr = cluster.seal_login("ghcr.io", &auth);
        assert_eq!(
            open_login(&docker, &store, "ghcr.io/acme/api", &ghcr)
                .await
                .unwrap(),
            auth
        );
        server.abort();
    }

    // Ployz Cloud may ask for any tag of any host it saves a login for, so neither the words
    // nor the time of a failure may tell it what this Server reached.
    #[tokio::test]
    async fn a_tag_resolves_with_the_kept_login_and_every_failure_looks_the_same() {
        const FOUND: &str =
            "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        let app = Router::new().fallback(
            move |uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                if uri.path().ends_with("/info") {
                    return (StatusCode::OK, "{}".to_owned());
                }
                assert!(uri.path().contains("/distribution/"), "{uri}");
                assert!(headers.contains_key("x-registry-auth"), "{uri}");
                let digest = |digest: &str| {
                    let answer = serde_json::json!({
                        "Descriptor": { "digest": digest, "size": 1 }, "Platforms": [],
                    });
                    (StatusCode::OK, answer.to_string())
                };
                if uri.path().contains("web:1.4") || uri.path().contains("bare:latest") {
                    digest(FOUND)
                } else if uri.path().contains("odd") {
                    digest("10.0.0.5 said hello")
                } else if uri.path().contains("silent") {
                    std::future::pending().await
                } else {
                    let said = serde_json::json!({ "message": "dial tcp 10.0.0.5:443: refused" });
                    (StatusCode::INTERNAL_SERVER_ERROR, said.to_string())
                }
            },
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            60,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let cluster = crate::sealed_env::test_support::Cluster::new();
        let store = cluster.store();
        let auth = RegistryAuth {
            username: Some("octocat".into()),
            password: "token".into(),
        };
        let login = cluster.seal_login("ghcr.io", &auth);
        for image in ["ghcr.io/acme/web:1.4", "ghcr.io/acme/bare"] {
            let found = resolve(&docker, &store, image, &login, RESOLVE_WAIT).await;
            assert_eq!(found.unwrap().as_str(), FOUND, "{image}");
        }
        let wait = Duration::from_millis(300);
        for image in [
            "ghcr.io/acme/refused:1",
            "ghcr.io/acme/odd:1",
            "ghcr.io/acme/silent:1",
            // The login is another registry's, so nothing is asked.
            "evil.example/acme/web:1.4",
        ] {
            let asked = tokio::time::Instant::now();
            let found = resolve(&docker, &store, image, &login, wait).await;
            assert_eq!(found, None, "{image}");
            assert!(asked.elapsed() >= wait, "{image} failed early");
        }
        server.abort();
    }

    // Catches a saved login that stops being good, or that Cloud swapped, stopping every
    // public image of its registry, and a refusal that hides why the login failed.
    #[tokio::test]
    async fn a_kept_login_that_fails_leaves_public_images_pulling() {
        let presented = Arc::new(Mutex::new(Vec::new()));
        let captured = presented.clone();
        let app = Router::new().fallback(
            move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
                let captured = captured.clone();
                async move {
                    if uri.path().ends_with("/info") {
                        return (StatusCode::OK, "{}".to_owned());
                    }
                    let login = headers.contains_key("x-registry-auth");
                    captured.lock().unwrap().push(login);
                    let public = uri.query().unwrap_or_default().contains("nginx");
                    if public && !login {
                        return (StatusCode::OK, "{}\n".to_owned());
                    }
                    let why = if login {
                        "the login is wrong"
                    } else {
                        "no login"
                    };
                    let body = serde_json::json!({ "message": why }).to_string();
                    (StatusCode::INTERNAL_SERVER_ERROR, body)
                }
            },
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let cluster = crate::sealed_env::test_support::Cluster::new();
        let sealing = cluster.store();
        let auth = RegistryAuth {
            username: Some("octocat".into()),
            password: "token".into(),
        };
        let login = cluster.seal_login("docker.io", &auth);
        let foreign =
            crate::sealed_env::test_support::Cluster::new().seal_login("docker.io", &auth);
        let pull = async |image: &str, credential: Credential<'_>| {
            presented.lock().unwrap().clear();
            let pulled = pull_with(&docker, &Flights::default(), image, credential).await;
            let error = pulled
                .err()
                .map(|error| ployz_core::error_chain::inline(&error));
            (error, presented.lock().unwrap().clone())
        };
        let kept = |login| Credential::of(None, None, Some(login), &sealing);

        assert_eq!(pull("nginx", kept(&login)).await, (None, vec![true, false]));
        // One that doesn't open never reaches Docker.
        assert_eq!(pull("nginx", kept(&foreign)).await, (None, vec![false]));
        let (error, tries) = pull("acme/private", kept(&login)).await;
        assert!(error.unwrap().contains("the login is wrong"));
        assert_eq!(tries, [true, false]);
        // A login the caller sent is the one it asked for, so nothing else is tried.
        let sent = Credential::of(Some(&login), None, Some(&foreign), &sealing);
        let (error, tries) = pull("nginx", sent).await;
        assert!(error.unwrap().contains("the login is wrong"));
        assert_eq!(tries, [true]);
        server.abort();
    }

    #[tokio::test]
    async fn pulls_only_the_requested_tag_or_digest() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            let captured = captured.clone();
            async move {
                let image = reqwest::Url::parse(&format!("http://docker{uri}"))
                    .unwrap()
                    .query_pairs()
                    .find(|(key, _)| key == "fromImage")
                    .unwrap()
                    .1
                    .into_owned();
                captured.lock().unwrap().push(image);
                (StatusCode::OK, "{}\n")
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        for (image, expected) in [
            ("whoami", "whoami:latest"),
            ("traefik/whoami", "traefik/whoami:latest"),
            ("localhost:5000/app", "localhost:5000/app:latest"),
            ("localhost:5000/app:v1", "localhost:5000/app:v1"),
            ("[::1]:5000/app", "[::1]:5000/app:latest"),
            ("app@sha256:abcd", "app@sha256:abcd"),
        ] {
            prepare_image(
                &docker,
                &Flights::default(),
                image,
                PullPolicy::Always,
                None,
            )
            .await
            .unwrap();
            assert_eq!(requests.lock().unwrap().pop().as_deref(), Some(expected));
        }
        server.abort();
    }

    #[tokio::test]
    async fn a_private_pull_carries_its_credentials() {
        let headers = Arc::new(Mutex::new(Vec::new()));
        let captured = headers.clone();
        let app = Router::new().fallback(move |request: axum::http::HeaderMap| {
            let captured = captured.clone();
            async move {
                captured
                    .lock()
                    .unwrap()
                    .push(request.get("x-registry-auth").cloned());
                (StatusCode::OK, "{}\n")
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let auth = RegistryAuth {
            username: Some("octocat".into()),
            password: "token".into(),
        };
        let flights = Flights::default();
        prepare_image(
            &docker,
            &flights,
            "ghcr.io/acme/api",
            PullPolicy::Always,
            Some(&auth),
        )
        .await
        .unwrap();
        prepare_image(&docker, &flights, "nginx", PullPolicy::Always, None)
            .await
            .unwrap();
        server.abort();
        let headers = headers.lock().unwrap().clone();
        let [Some(private), public] = headers.as_slice() else {
            panic!("expected two pulls, the first with credentials: {headers:?}");
        };
        let decoded = base64::engine::general_purpose::URL_SAFE
            .decode(private.as_bytes())
            .unwrap();
        let decoded: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(decoded.get("username"), Some(&"octocat".into()));
        assert_eq!(decoded.get("password"), Some(&"token".into()));
        assert!(
            public
                .as_ref()
                .is_none_or(|header| !header.to_str().unwrap().contains("token"))
        );
    }

    struct GatedDocker {
        docker: Docker,
        flights: Flights,
        gate: Arc<tokio::sync::Semaphore>,
        arrived: Arc<tokio::sync::Semaphore>,
        logins: Arc<Mutex<Vec<Option<String>>>>,
        server: tokio::task::JoinHandle<()>,
    }

    async fn gated_docker() -> GatedDocker {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let arrived = Arc::new(tokio::sync::Semaphore::new(0));
        let logins = Arc::new(Mutex::new(Vec::new()));
        let (waiting, reached, counted) = (gate.clone(), arrived.clone(), logins.clone());
        let app = Router::new().fallback(move |headers: axum::http::HeaderMap| {
            let (waiting, reached, counted) = (waiting.clone(), reached.clone(), counted.clone());
            async move {
                counted.lock().unwrap().push(
                    headers
                        .get("x-registry-auth")
                        .map(|login| login.to_str().unwrap().to_owned()),
                );
                reached.add_permits(1);
                waiting.acquire().await.unwrap().forget();
                (StatusCode::OK, "{}\n")
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        GatedDocker {
            docker,
            flights: Flights::default(),
            gate,
            arrived,
            logins,
            server,
        }
    }

    #[tokio::test]
    async fn overlapping_pulls_of_one_image_share_one_docker_pull_and_a_later_one_pulls_again() {
        let GatedDocker {
            docker,
            flights,
            gate,
            arrived,
            logins: pulls,
            server,
        } = gated_docker().await;
        let both = async {
            tokio::join!(
                prepare_image(&docker, &flights, "nginx", PullPolicy::Always, None),
                prepare_image(&docker, &flights, "nginx", PullPolicy::Always, None),
            )
        };
        let open = async {
            arrived.acquire().await.unwrap().forget();
            gate.add_permits(2);
        };
        let ((first, second), ()) = tokio::join!(both, open);
        first.unwrap();
        second.unwrap();
        assert_eq!(pulls.lock().unwrap().len(), 1);
        prepare_image(&docker, &flights, "nginx", PullPolicy::Always, None)
            .await
            .unwrap();
        assert_eq!(pulls.lock().unwrap().len(), 2);
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_joins_a_running_pull_reports_its_progress() {
        use crate::progress::tests::{
            WINDOW, frames_during, longest_silence, never_answers, probe,
        };
        let arrived = Arc::new(tokio::sync::Semaphore::new(0));
        let reached = arrived.clone();
        let app = Router::new().fallback(move || {
            reached.add_permits(1);
            let events = futures_util::stream::unfold(0_u32, |sent| async move {
                tokio::time::sleep(WINDOW / 2).await;
                let event = serde_json::json!({ "id": "a", "status": "Downloading" });
                Some((
                    Ok::<_, std::convert::Infallible>(format!("{event}\n")),
                    sent + 1,
                ))
            });
            async move { axum::body::Body::from_stream(events) }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            3600,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let flights = Flights::default();
        let (leading, leading_flights) = (docker.clone(), flights.clone());
        let leader = tokio::spawn(async move {
            prepare_image(&leading, &leading_flights, "app", PullPolicy::Always, None).await
        });
        arrived.acquire().await.unwrap().forget();
        let work = async move {
            crate::progress::busy(prepare_image(
                &docker,
                &flights,
                "app",
                PullPolicy::Always,
                None,
            ))
            .await
            .unwrap();
            never_answers()
        };
        let mut stream = crate::progress::serve(
            crate::progress::Pulse::default(),
            probe(true, true),
            true,
            work,
        )
        .into_inner();
        let span = WINDOW * 4;
        let frames = frames_during(&mut stream, span).await;
        assert!(longest_silence(&frames, span) < WINDOW, "{frames:?}");
        assert!(
            frames
                .iter()
                .all(|(_, work)| work.phase.step() == ployz_core::ServerStep::Pulling),
            "{frames:?}"
        );
        assert_eq!(arrived.available_permits(), 0);
        leader.abort();
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_pull_queued_behind_another_on_docker_moves_while_that_one_downloads() {
        use crate::progress::tests::{
            WINDOW, frames_during, longest_silence, never_answers, probe,
        };
        use futures_util::StreamExt as _;
        let downloading = WINDOW * 3;
        let arrived = Arc::new(tokio::sync::Semaphore::new(0));
        let reached = arrived.clone();
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            reached.add_permits(1);
            async move { queued_or_busy(&uri, downloading) }
        });
        fn queued_or_busy(
            uri: &axum::http::Uri,
            downloading: std::time::Duration,
        ) -> axum::body::Body {
            let line = |status: &str| {
                Ok::<_, std::convert::Infallible>(format!(
                    "{}\n",
                    serde_json::json!({ "id": "a", "status": status })
                ))
            };
            if uri.query().is_some_and(|query| query.contains("queued")) {
                let events = futures_util::stream::once(async move { line("Pulling from queued") })
                    .chain(futures_util::stream::pending());
                return axum::body::Body::from_stream(events);
            }
            let events = futures_util::stream::unfold(0_u32, move |sent| async move {
                (WINDOW / 2 * sent < downloading).then_some(())?;
                tokio::time::sleep(WINDOW / 2).await;
                Some((line("Downloading"), sent + 1))
            });
            axum::body::Body::from_stream(events)
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let docker = Docker::connect_with_http(
            &format!("http://{address}"),
            3600,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let flights = Flights::default();
        let (leading, leading_flights) = (docker.clone(), flights.clone());
        let leader = tokio::spawn(async move {
            prepare_image(&leading, &leading_flights, "busy", PullPolicy::Always, None).await
        });
        arrived.acquire().await.unwrap().forget();
        let work = async move {
            crate::progress::busy(prepare_image(
                &docker,
                &flights,
                "queued",
                PullPolicy::Always,
                None,
            ))
            .await
            .unwrap();
            never_answers()
        };
        let mut stream = crate::progress::serve(
            crate::progress::Pulse::default(),
            probe(true, true),
            true,
            work,
        )
        .into_inner();
        let frames = frames_during(&mut stream, downloading).await;
        assert!(longest_silence(&frames, downloading) < WINDOW, "{frames:?}");
        leader.await.unwrap().unwrap();
        let after = frames_during(&mut stream, WINDOW * 2).await;
        assert!(after.len() <= 1, "{after:?}");
        server.abort();
    }

    #[tokio::test]
    async fn a_caller_that_leaves_a_shared_pull_leaves_it_running_for_the_other() {
        let GatedDocker {
            docker,
            flights,
            gate,
            arrived,
            logins: pulls,
            server,
        } = gated_docker().await;
        let mut leaving = Box::pin(prepare_image(
            &docker,
            &flights,
            "redis",
            PullPolicy::Always,
            None,
        ));
        let mut staying = Box::pin(prepare_image(
            &docker,
            &flights,
            "redis",
            PullPolicy::Always,
            None,
        ));
        tokio::select! {
            biased;
            _ = &mut leaving => panic!("the pull waits on the gate"),
            permit = arrived.acquire() => permit.unwrap().forget(),
        }
        assert!(futures_util::poll!(staying.as_mut()).is_pending());
        drop(leaving);
        gate.add_permits(1);
        staying.await.unwrap();
        assert_eq!(pulls.lock().unwrap().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn overlapping_pulls_with_different_logins_each_pull() {
        let GatedDocker {
            docker,
            flights,
            gate,
            arrived,
            logins: pulls,
            server,
        } = gated_docker().await;
        let login = |password: &str| RegistryAuth {
            username: Some("octocat".into()),
            password: password.into(),
        };
        let (one, other) = (login("one"), login("other"));
        let both = async {
            tokio::join!(
                prepare_image(
                    &docker,
                    &flights,
                    "ghcr.io/acme/api",
                    PullPolicy::Always,
                    Some(&one)
                ),
                prepare_image(
                    &docker,
                    &flights,
                    "ghcr.io/acme/api",
                    PullPolicy::Always,
                    Some(&other)
                ),
                prepare_image(
                    &docker,
                    &flights,
                    "ghcr.io/acme/api",
                    PullPolicy::Always,
                    None
                ),
            )
        };
        let open = async {
            tokio::time::timeout(std::time::Duration::from_secs(30), arrived.acquire_many(3))
                .await
                .expect("each login reaches Docker with its own pull")
                .unwrap()
                .forget();
            gate.add_permits(3);
        };
        let ((first, second, third), ()) = tokio::join!(both, open);
        first.unwrap();
        second.unwrap();
        third.unwrap();
        let pulls = pulls.lock().unwrap().clone();
        assert_eq!(pulls.len(), 3);
        assert_eq!(pulls.iter().filter(|login| login.is_some()).count(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn pull_policies_preserve_errors_and_drain_the_stream() {
        for (policy, inspect_status, pull_body, expected_paths, succeeds) in [
            (
                PullPolicy::Never,
                StatusCode::INTERNAL_SERVER_ERROR,
                "",
                vec![],
                true,
            ),
            (
                PullPolicy::Missing,
                StatusCode::OK,
                "",
                vec!["inspect"],
                true,
            ),
            (
                PullPolicy::Missing,
                StatusCode::NOT_FOUND,
                "{}\n{}\n",
                vec!["inspect", "pull"],
                true,
            ),
            (
                PullPolicy::Missing,
                StatusCode::INTERNAL_SERVER_ERROR,
                "",
                vec!["inspect"],
                false,
            ),
            (
                PullPolicy::Always,
                StatusCode::OK,
                "{}\n{}\n",
                vec!["pull"],
                true,
            ),
            (
                PullPolicy::Always,
                StatusCode::OK,
                "{}\ninvalid-json\n",
                vec!["pull"],
                false,
            ),
        ] {
            let paths = Arc::new(Mutex::new(Vec::new()));
            let requests = paths.clone();
            let app = Router::new().fallback(move |uri: axum::http::Uri| {
                let requests = requests.clone();
                async move {
                    if uri.path().ends_with("/images/create") {
                        requests.lock().unwrap().push("pull");
                        (StatusCode::OK, pull_body)
                    } else {
                        assert!(uri.path().ends_with("/images/test/json"));
                        requests.lock().unwrap().push("inspect");
                        (inspect_status, "{}")
                    }
                }
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let docker = Docker::connect_with_http(
                &format!("http://{address}"),
                5,
                bollard::API_DEFAULT_VERSION,
            )
            .unwrap();
            let result = prepare_image(&docker, &Flights::default(), "test", policy, None).await;
            server.abort();
            assert_eq!(result.is_ok(), succeeds, "{policy:?}: {result:?}");
            assert_eq!(*paths.lock().unwrap(), expected_paths, "{policy:?}");
        }
    }
}
