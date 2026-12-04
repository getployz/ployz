//! Docker image preparation shared by workloads and managed services.

use bollard::{Docker, auth::DockerCredentials, errors::Error};
use ployz_core::{PullPolicy, RegistryAuth};

pub(crate) use flight::Flights;

/// What a pull presents to the image's registry.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Credential<'a> {
    /// A caller's own login, or none.
    Auth(Option<&'a RegistryAuth>),
    /// The Service's sealed login, which this Machine opens with its Sealing Key only for
    /// a pull it issues.
    Sealed {
        login: &'a ployz_core::SealedLogin,
        sealing: &'a crate::sealed_env::SealingKeyStore,
    },
}

impl Credential<'_> {
    /// `self` as a pull of `image` presents it. The only place a sealed login opens, so
    /// only a pull that goes to the registry asks whether this Server may send it there.
    async fn open(
        self,
        docker: &Docker,
        image: &str,
    ) -> Result<Option<RegistryAuth>, crate::docker::Error> {
        match self {
            Self::Auth(auth) => Ok(auth.cloned()),
            Self::Sealed { login, sealing } => {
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
    /// A drain copied this image, by its content, here; creation runs exactly it, whatever
    /// the spec's tag names now. Unsigned, it runs only once this Machine pulled it from
    /// the spec's repository by digest, with no login.
    Pinned(&'auth ployz_core::ImageDigest),
    /// A Free Build loaded this image, and its receipt held: creation runs exactly it from
    /// this Machine's store, never pulled, whatever the spec's image names.
    Free(&'auth FreeImage),
    /// The image a Volume start placed here before its promote, by the ID it read then:
    /// creation runs that ID and reaches no registry, wherever the tag points since.
    /// Unsigned, the ID must be one a free pull placed; any other is pulled again as
    /// [`Self::Policy`] is.
    Placed(&'auth str),
}

/// An image a Free Build of this Cluster loaded, by its ID: a receipt whose MAC held under
/// this Machine's Sealing Key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FreeImage(ployz_core::ImageDigest);

impl FreeImage {
    /// The image `receipt` names, once its MAC holds under this Machine's Sealing Key.
    ///
    /// # Errors
    /// Returns [`FreeImageRefusal::NotThisCluster`] for a receipt no Machine of this
    /// Cluster made, and the key's own error when this Machine holds no usable key.
    pub(crate) fn check(
        receipt: &ployz_core::FreeReceipt,
        sealing: &crate::sealed_env::SealingKeyStore,
    ) -> Result<Self, crate::docker::Error> {
        if sealing.made_free_receipt(receipt)? {
            Ok(Self(receipt.image.clone()))
        } else {
            Err(crate::docker::Error::FreeImage(
                FreeImageRefusal::NotThisCluster(receipt.image.clone()),
            ))
        }
    }

    pub(crate) fn id(&self) -> &ployz_core::ImageDigest {
        &self.0
    }

    /// `image` as if its receipt held, for a test past the check.
    #[cfg(test)]
    pub(crate) fn for_test(image: ployz_core::ImageDigest) -> Self {
        Self(image)
    }
}

/// Why an unsigned creation won't run the image its Free receipt names.
#[derive(Debug, thiserror::Error)]
pub enum FreeImageRefusal {
    #[error("no Server of this Cluster made the receipt for image {0}")]
    NotThisCluster(ployz_core::ImageDigest),
    #[error("image {0} isn't on this Server; copy it here, then create the Container again")]
    Absent(ployz_core::ImageDigest),
    #[error("the image ID {pinned} and the Free receipt's image {receipt} differ; send one")]
    Conflicts {
        pinned: ployz_core::ImageDigest,
        receipt: ployz_core::ImageDigest,
    },
}

/// `image`'s repository, registry and port kept, pinned to `id`: `repo:tag` becomes
/// `repo@sha256:…`.
pub(crate) fn pinned_reference(image: &str, id: &ployz_core::ImageDigest) -> String {
    format!("{}@{id}", ployz_core::image_repository(image))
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
/// decision issues: an image held here, or one `Never` leaves, opens no login.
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
) -> Result<(), crate::docker::Error> {
    if pulls(docker, image, policy)
        .await
        .map_err(crate::docker::Error::ImagePull)?
    {
        pull_with(docker, flights, image, credential).await?;
    }
    Ok(())
}

/// Pull `image` from its registry, presenting `credential`, which opens only now that the
/// pull is issued.
///
/// # Errors
///
/// Returns the login's refusal, or [`crate::docker::Error::ImagePull`] when the pull fails.
pub(crate) async fn pull_with(
    docker: &Docker,
    flights: &Flights,
    image: &str,
    credential: Credential<'_>,
) -> Result<(), crate::docker::Error> {
    let auth = credential.open(docker, image).await?;
    pull_image(docker, flights, image, auth.as_ref())
        .await
        .map_err(crate::docker::Error::ImagePull)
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
    const PINNED: [&str; 3] = [
        crate::corrosion::IMAGE,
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
        if pulled.changed().await.is_err() {
            return Err(Error::DockerStreamError {
                error: "the image pull stopped before it finished".into(),
            });
        }
    }
}

mod flight {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    };

    use bollard::{
        Docker, auth::DockerCredentials, errors::Error, query_parameters::CreateImageOptionsBuilder,
    };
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

    /// The registry pulls running against one Docker, which overlapping pulls of the same
    /// image with the same login join.
    #[derive(Clone, Default)]
    pub(crate) struct Flights(Arc<Mutex<Table>>);

    #[derive(Default)]
    struct Table {
        next: u64,
        running: HashMap<Key, (u64, Weak<Flight>, watch::Receiver<Pulled>)>,
    }

    impl Flights {
        fn lock(&self) -> MutexGuard<'_, Table> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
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
                    let outcome = pull(&docker, &name, auth.as_ref(), &sender).await;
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
    ) -> Result<(), Error> {
        let mut downloads = Downloads::begin();
        let pull = docker
            .create_image(
                Some(
                    CreateImageOptionsBuilder::default()
                        .from_image(name)
                        .build(),
                ),
                None,
                auth.map(|auth| DockerCredentials {
                    username: auth.username.clone(),
                    password: Some(auth.password.clone()),
                    ..Default::default()
                }),
            )
            .try_for_each(move |event| {
                if let (Some(id), Some(status)) = (&event.id, &event.status) {
                    downloads.saw(id, status);
                }
                sender.send_modify(|pulled| {
                    pulled.phase = Some(downloads.phase());
                    pulled.on_registry = downloads.on_registry();
                });
                std::future::ready(Ok(()))
            });
        crate::trace::docker("pull", pull).await
    }

    pub(super) fn lossy_copy(error: &Error) -> Error {
        if let Error::DockerResponseServerError {
            status_code,
            message,
        } = error
        {
            return Error::DockerResponseServerError {
                status_code: *status_code,
                message: message.clone(),
            };
        }
        let error = if let Error::DockerStreamError { error } = error {
            error.clone()
        } else {
            error.to_string()
        };
        Error::DockerStreamError { error }
    }
}

pub(crate) struct Downloads {
    announced: std::collections::BTreeSet<String>,
    downloading: std::collections::BTreeSet<String>,
    done: std::collections::BTreeSet<String>,
    downloaded_any: bool,
    away: crate::progress::Away,
}

impl Downloads {
    pub(crate) fn begin() -> Self {
        Self {
            announced: std::collections::BTreeSet::new(),
            downloading: std::collections::BTreeSet::new(),
            done: std::collections::BTreeSet::new(),
            downloaded_any: false,
            away: crate::progress::Away::begin(),
        }
    }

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
        if self.on_registry() {
            self.away.left();
        } else {
            self.away.arrived();
        }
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

/// Why this Machine does not run an image under a spec nothing signed.
#[derive(Debug, thiserror::Error)]
pub enum UnsignedImage {
    #[error("this Server could not pull the image with no login")]
    Pull(#[source] Error),
    #[error("the image's registry {0} could not be found")]
    Unresolved(String, #[source] std::io::Error),
    #[error("the image's registry {0} answers on a local or private address")]
    Private(String),
    #[error("the registry named no digest for the image")]
    NoDigest,
    #[error("the image changed while its Container was created")]
    Moved,
    #[error("this Server has not pulled it, and its pull policy is never")]
    NeverPulled,
}

/// Pull `image` from a public registry with no login, whatever is here under its name,
/// and answer the ID of the image that pull placed. A tag is resolved to its digest first,
/// with no login, and only the digest is pulled: the pull writes no name, so a tag here
/// keeps naming what a caller with Full access put under it.
pub(crate) async fn pull_public(
    docker: &Docker,
    flights: &Flights,
    image: &str,
) -> Result<String, UnsignedImage> {
    require_public_registry(image).await?;
    let pinned = match ployz_core::ImageRef::new(image).digest {
        Some(digest) => format!("{}@{digest}", ployz_core::image_repository(image)),
        None => {
            let digest = docker
                .inspect_registry_image(&tagged(image), None)
                .await
                .map_err(UnsignedImage::Pull)?
                .descriptor
                .digest
                .ok_or(UnsignedImage::NoDigest)?;
            format!("{}@{digest}", ployz_core::image_repository(image))
        }
    };
    pull_image(docker, flights, &pinned, None)
        .await
        .map_err(UnsignedImage::Pull)?;
    docker
        .inspect_image(&pinned)
        .await
        .map_err(UnsignedImage::Pull)?
        .id
        .ok_or(UnsignedImage::NoDigest)
}

/// Why this Machine does not run an image under a registry rule.
#[derive(Debug, thiserror::Error)]
pub enum RegistryPull {
    #[error(transparent)]
    Registry(UnsignedImage),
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
    // Every such pull asks the registry, so the login opens here.
    let auth = credential
        .open(docker, reference)
        .await
        .map_err(|error| RegistryPull::Login(Box::new(error)))?;
    let auth = auth.as_ref();
    let credentials = || {
        auth.map(|auth| DockerCredentials {
            username: auth.username.clone(),
            password: Some(auth.password.clone()),
            ..Default::default()
        })
    };
    let answered = docker
        .inspect_registry_image(reference, credentials())
        .await
        .map_err(RegistryPull::Inspect)?
        .descriptor
        .digest
        .unwrap_or_default();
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
    #[error("could not read Docker's registry settings")]
    Unread(#[source] Error),
}

/// The login `login` holds, to pull `image` with: only when it was sealed for the host
/// Docker pulls `image` from, and Docker sends it to that host alone, over TLS.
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
            return Err(LoginRefused::Mirrored.into());
        }
    } else if insecure(host, &index, settings.insecure_registry_cidrs.as_deref()).await {
        return Err(LoginRefused::Insecure(host.to_owned()).into());
    }
    Ok(sealing.open_login(login)?)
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
async fn require_public_registry(image: &str) -> Result<(), UnsignedImage> {
    let Some(registry) = ployz_core::image_registry(image) else {
        return Ok(());
    };
    let target = registry_target(registry);
    let mut addresses = tokio::net::lookup_host(&target)
        .await
        .map_err(|error| UnsignedImage::Unresolved(registry.to_owned(), error))?
        .peekable();
    if addresses.peek().is_none() || addresses.any(|address| !public(address.ip())) {
        return Err(UnsignedImage::Private(registry.to_owned()));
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
        let corrosion = crate::corrosion::IMAGE;
        let (through, repo, tag) = over_ipv6(corrosion, || false).unwrap();
        assert_eq!(
            through,
            format!("ployz.sh/{}", corrosion.strip_prefix("ghcr.io/").unwrap())
        );
        assert_eq!(repo, "ghcr.io/getployz/corrosion");
        assert!(
            corrosion.ends_with(tag.strip_prefix("ployz-pin-").unwrap()),
            "{tag}"
        );
        assert_eq!(ployz_core::retained_digest(&format!("{repo}:{tag}")), None);
        assert!(over_ipv6(crate::docker::UNREGISTRY_IMAGE.as_str(), || false).is_some());
        assert!(over_ipv6(crate::images::COLLECTOR.as_str(), || false).is_some());

        assert_eq!(over_ipv6(corrosion, || true), None);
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
                let mut downloads = Downloads::begin();
                downloads.saw("a", "Already exists");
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
                let mut downloads = Downloads::begin();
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
                    Err(UnsignedImage::Private(_))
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
        let open = |image: &'static str, host: &str| {
            let login = cluster.seal_login(host, &auth);
            let (docker, store) = (&docker, &store);
            async move { open_login(docker, store, image, &login).await }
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
