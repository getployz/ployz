//! Images on this Machine: a deploy's registry pull, and Image Cleanup, which finds
//! each repository's superseded images and removes them unforced, keeping any a
//! Container uses.
//!
//! Only `repository:ployz-sha256-*` tags are candidates. Builds, Direct Image Transfer
//! and a Deploy's own registry pull write them; an image a user pulled has none.

use std::collections::{BTreeSet, HashMap, HashSet};

use bollard::{
    errors::Error as DockerError,
    query_parameters::{
        ListContainersOptionsBuilder, ListImagesOptionsBuilder, RemoveImageOptions,
    },
};
use ployz_core::{
    DOCKER_ROOT_NEARLY_FULL_BYTES, DiskFull, DiskSpace, ExposedPort, ImageRemoval,
    ImageRemovalOutcome, ImageSummary, ImagesRemoved, MachineImages, PullPolicy, RETENTION_TAG,
};

use super::{Error, LocalDocker, Status, classify, containerd_store, project_image};

/// Unused images kept for rollback.
const KEEP: usize = 3;
/// Unused images kept when the Docker root is nearly full.
const KEEP_UNDER_PRESSURE: usize = 1;
/// Beyond [`KEEP`], an unused image goes once this idle.
const IDLE_SECONDS: i64 = 7 * 24 * 60 * 60;
const HOLD_SECONDS: i64 = 60 * 60;
/// Below this free share of the Docker root, keep only [`KEEP_UNDER_PRESSURE`].
const PRESSURE_FREE_PERCENT: u64 = 20;
/// ENOSPC, as Docker words it.
pub const OUT_OF_SPACE: &str = "no space left on device";
/// The steps in which containerd writes a pulled layer to disk.
const LAYER_WRITES: [&str; 3] = [
    "failed to extract layer",
    "failed to register layer",
    "failed commit on ref",
];
/// Where containerd keeps the image store Ployz has Docker use.
pub const CONTAINERD_ROOT: &str = "/var/lib/containerd";
/// How long a failed pull waits on `docker info` before reporting the failure as is.
const DISK_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(3);

/// What Docker holds as images on this Machine: pulling, listing and Image Cleanup.
#[derive(Clone)]
pub struct Images {
    docker: LocalDocker,
    held: HeldDigests,
}

/// When a Deploy last asked for each digest here or a peer delivered it: Docker keeps
/// the tag time of an image already held.
#[derive(Clone, Default)]
struct HeldDigests(std::sync::Arc<std::sync::Mutex<HashMap<String, std::time::Instant>>>);

impl HeldDigests {
    fn hold(&self, image: &str) {
        if let Some(digest) = ployz_core::ImageRef::new(image).digest {
            self.0
                .lock()
                .expect("held digests lock")
                .insert(digest.to_owned(), std::time::Instant::now());
        }
    }

    fn within(&self, seconds: i64) -> BTreeSet<String> {
        let within = std::time::Duration::from_secs(seconds.unsigned_abs());
        let mut held = self.0.lock().expect("held digests lock");
        held.retain(|_, at| at.elapsed() < within);
        held.keys().cloned().collect()
    }
}

pub(crate) enum ClusterServices {
    Known(BTreeSet<String>),
    Unknown,
}

impl Images {
    pub(super) fn new(docker: LocalDocker) -> Self {
        Self {
            docker,
            held: HeldDigests::default(),
        }
    }

    /// Make `image` present as `policy` asks, confirm Docker holds it, and answer
    /// the ports its config exposes.
    ///
    /// # Errors
    ///
    /// Returns when the pull fails or the image is absent afterwards, as under `Never`.
    pub(crate) async fn pull_image(
        &self,
        image: &str,
        policy: PullPolicy,
        credential: crate::docker_image::Credential<'_>,
    ) -> Result<Vec<ExposedPort>, Error> {
        let docker = &self.docker.client;
        match crate::docker_image::prepare(docker, &self.docker.flights, image, policy, credential)
            .await
        {
            Ok(true) => self.retain(image).await,
            Ok(false) => {}
            Err(error) => return Err(self.pull_failure(error).await),
        }
        self.held.hold(image);
        self.exposed_ports(image).await
    }

    /// Make `image` present as `policy` asks, with `credential` for a pull it issues,
    /// and answer the ID it names here now, so a creation can run that ID whatever the
    /// tag names later. A sealed login pulls an absent image even under `Never`, so a
    /// Move's check proves the pull before the image is copied here.
    ///
    /// # Errors
    ///
    /// As [`Self::pull_image`], [`Error::ImageAbsent`] when `policy` pulls nothing and
    /// the image isn't here, and when Docker names no ID for it.
    pub(crate) async fn place(
        &self,
        image: &str,
        policy: PullPolicy,
        credential: crate::docker_image::Credential<'_>,
    ) -> Result<String, Error> {
        let docker = &self.docker.client;
        let policy = match (credential, policy) {
            (crate::docker_image::Credential::Sealed { .. }, PullPolicy::Never) => {
                PullPolicy::Missing
            }
            _ => policy,
        };
        // The ID read and the pull decision are one inspect, so an image that goes after
        // it was found is still the one answered, and one found absent pulls with the login.
        if policy != PullPolicy::Always {
            match docker.inspect_image(image).await {
                Ok(inspected) => return inspected.id.ok_or(Error::MissingField("image ID")),
                Err(source)
                    if policy == PullPolicy::Never
                        && crate::docker_image::is_not_found(&source) =>
                {
                    return Err(Error::ImageAbsent {
                        image: image.to_owned(),
                        source,
                    });
                }
                Err(source) if crate::docker_image::is_not_found(&source) => {}
                Err(error) => return Err(Error::ImagePull(error)),
            }
        }
        if let Err(error) =
            crate::docker_image::pull_with(docker, &self.docker.flights, image, credential).await
        {
            return Err(self.pull_failure(error).await);
        }
        self.retain(image).await;
        docker
            .inspect_image(image)
            .await
            .map_err(Error::ImagePull)?
            .id
            .ok_or(Error::MissingField("image ID"))
    }

    /// The image `id` names, which [`Self::place`] answered before a promote, confirmed
    /// here. Reaches no registry and reads no tag.
    ///
    /// # Errors
    ///
    /// Returns [`Error::PlacedImageGone`] when Docker no longer holds it.
    pub(crate) async fn placed(&self, id: &str) -> Result<String, Error> {
        match self.docker.client.inspect_image(id).await {
            Ok(_) => Ok(id.to_owned()),
            Err(source) if crate::docker_image::is_not_found(&source) => {
                Err(Error::PlacedImageGone {
                    image: id.to_owned(),
                    source,
                })
            }
            Err(error) => Err(Error::Docker(error)),
        }
    }

    /// Give `image`, which this daemon just pulled from its registry for a Deploy, its
    /// retention name, so Image Cleanup counts it in its repository. A name it can't
    /// write is only logged: the pull stands, and the image stays as a user's would.
    async fn retain(&self, image: &str) {
        let docker = &self.docker.client;
        let inspected = match docker.inspect_image(image).await {
            Ok(inspected) => inspected,
            Err(error) => {
                tracing::warn!(image, error = %ployz_core::error_chain::inline(&error), "Image Cleanup could not read a pulled image");
                return;
            }
        };
        let Some(pinned) = pulled_pin(image, inspected.repo_digests.as_deref().unwrap_or_default())
        else {
            return;
        };
        let (Some(id), Some(name)) = (inspected.id, ployz_core::retention_tag(&pinned)) else {
            return;
        };
        if ployz_core::retained_digest(&name).is_some_and(|digest| daemon_pin(digest.as_str())) {
            return;
        }
        let Some((repo, tag)) = name.rsplit_once(':') else {
            return;
        };
        self.held.hold(&pinned);
        let options = bollard::query_parameters::TagImageOptions {
            repo: Some(repo.to_owned()),
            tag: Some(tag.to_owned()),
        };
        if let Err(error) = docker.tag_image(&id, Some(options)).await {
            tracing::warn!(image, error = %ployz_core::error_chain::inline(&error), "Image Cleanup could not name a pulled image");
        }
    }

    async fn exposed_ports(&self, reference: &str) -> Result<Vec<ExposedPort>, Error> {
        let inspect = self
            .docker
            .client
            .inspect_image(reference)
            .await
            .map_err(Error::ImagePull)?;
        Ok(exposed_ports(
            inspect
                .config
                .and_then(|config| config.exposed_ports)
                .unwrap_or_default(),
        ))
    }

    /// `error` from a registry or peer pull, as a full disk when the Docker root, or
    /// containerd's store where Docker keeps images, has almost no free space left:
    /// containerd then fails mid-extract with whatever call ran out. A directory it
    /// can't measure, such as a Docker root `docker info` doesn't answer within
    /// [`DISK_READ_BOUND`], is left out; with none, `error` stays as it is.
    pub(crate) async fn pull_failure(&self, error: Error) -> Error {
        if disk_sign(&error).is_none() {
            return error;
        }
        let space = |dir: String| {
            let (_, free_bytes) = crate::host_capacity::filesystem_space(&dir).ok()?;
            Some((dir, free_bytes))
        };
        let docker_root = tokio::time::timeout(DISK_READ_BOUND, self.docker.client.info())
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|info| info.docker_root_dir)
            .and_then(space);
        let stores: Vec<_> = space(CONTAINERD_ROOT.to_owned()).into_iter().collect();
        pull_failure(error, docker_root, &stores)
    }

    pub async fn list_images(
        &self,
        reference: Option<&str>,
        last_tagged: bool,
    ) -> Result<MachineImages, Error> {
        let filters = reference
            .map(|reference| HashMap::from([("reference", vec![reference])]))
            .unwrap_or_default();
        self.listed(&filters, last_tagged).await
    }

    async fn listed(
        &self,
        filters: &HashMap<&str, Vec<&str>>,
        last_tagged: bool,
    ) -> Result<MachineImages, Error> {
        let options = ListImagesOptionsBuilder::default()
            .all(true)
            .filters(filters)
            .manifests(true)
            .build();
        let listed = self.docker.client.list_images(Some(options)).await?;
        let tagged = if last_tagged {
            futures_util::future::try_join_all(
                listed.iter().map(|image| self.last_tagged(&image.id)),
            )
            .await?
        } else {
            vec![None; listed.len()]
        };
        let images = listed
            .into_iter()
            .zip(tagged)
            .map(|(image, last_tagged)| ImageSummary {
                last_tagged,
                ..project_image(image)
            })
            .collect();
        let info = self.docker.client.info().await?;
        Ok(MachineImages {
            containerd_store: info.driver_status.as_deref().is_some_and(containerd_store),
            images,
            docker_root: info
                .docker_root_dir
                .and_then(|root| crate::host_capacity::filesystem_space(&root).ok())
                .map(|(total_bytes, free_bytes)| DiskSpace {
                    total_bytes,
                    free_bytes,
                }),
        })
    }

    /// Unix seconds this Machine last tagged the image, when Docker recorded it.
    pub(super) async fn last_tagged(&self, id: &str) -> Result<Option<i64>, Error> {
        match self.docker.client.inspect_image(id).await {
            Ok(image) => Ok(image
                .metadata
                .and_then(|metadata| metadata.last_tag_time)
                .and_then(|time| chrono::DateTime::parse_from_rfc3339(&time).ok())
                .map(|time| time.timestamp())
                .filter(|seconds| *seconds > 0)),
            // Removed between list and inspect.
            Err(error) if classify(&error) == Status::Absent => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Remove each repository's superseded build images.
    ///
    /// # Errors
    ///
    /// Returns when Docker cannot list images or Containers; per-reference failures
    /// are results.
    pub async fn prune_images(&self, repositories: &[String]) -> Result<ImagesRemoved, Error> {
        let now = chrono::Utc::now().timestamp();
        let mut references = Vec::new();
        for repository in repositories {
            let store = self
                .list_images(Some(&format!("{repository}{RETENTION_TAG}*")), true)
                .await?;
            references.extend(superseded(
                &store.images,
                repository,
                under_pressure(store.docker_root),
                now,
            ));
        }
        self.remove_unheld(references).await
    }

    pub(crate) fn hold(&self, image: &str) {
        self.held.hold(image);
    }

    async fn remove_unheld(&self, references: Vec<String>) -> Result<ImagesRemoved, Error> {
        let references = unheld(references, &self.held.within(HOLD_SECONDS));
        if references.is_empty() {
            return Ok(ImagesRemoved::default());
        }
        let mut names = Vec::with_capacity(references.len());
        for reference in references {
            let others = match self.docker.client.inspect_image(&reference).await {
                Ok(image) => image
                    .id
                    .map(|id| {
                        freed_with(
                            &reference,
                            image.repo_tags.as_deref().unwrap_or_default(),
                            image.repo_digests.as_deref().unwrap_or_default(),
                        )
                        .into_iter()
                        .map(|name| (name, Some(id.clone())))
                        .collect()
                    })
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            names.push((reference, None));
            names.extend(others);
        }
        self.remove(&names).await
    }

    pub(crate) async fn sweep_images(
        &self,
        services: &ClusterServices,
        threshold: &SweepPressure,
    ) -> Result<ImagesRemoved, Error> {
        let now = chrono::Utc::now().timestamp();
        let mut store = self.list_images(None, false).await?;
        store.images.retain(|image| {
            image
                .repo_tags
                .iter()
                .any(|tag| ployz_core::retained_digest(tag).is_some())
        });
        for image in &mut store.images {
            image.last_tagged = self.last_tagged(&image.id).await?;
        }
        let pressure = match threshold {
            SweepPressure::Fifth => under_pressure(store.docker_root),
            SweepPressure::BuildFloor(floor) => store.docker_root.is_some_and(|root| {
                under_pressure(Some(root))
                    || floor
                        .bytes(root.total_bytes)
                        .is_some_and(|floor| root.free_bytes < floor)
            }),
        };
        let mut references = swept(&store.images, pressure, now);
        if let ClusterServices::Known(services) = services {
            references.extend(orphaned(&store.images, services, now));
            references.sort();
            references.dedup();
        }
        self.remove_unheld(references).await
    }

    /// Remove each reference without force. A reference whose image any Container
    /// uses, running or not, is kept: Docker alone would untag it when the image
    /// carries another tag.
    ///
    /// # Errors
    ///
    /// Returns when Docker cannot list Containers; per-reference failures are results.
    pub async fn remove_images(&self, references: &[String]) -> Result<ImagesRemoved, Error> {
        let references = references
            .iter()
            .map(|reference| (reference.clone(), None))
            .collect::<Vec<_>>();
        self.remove(&references).await
    }

    /// As [`Self::remove_images`], where a reference paired with an image ID goes only
    /// while it still names that image: a tag that moved since is another image's now.
    async fn remove(
        &self,
        references: &[(String, Option<String>)],
    ) -> Result<ImagesRemoved, Error> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        let in_use = self
            .docker
            .client
            .list_containers(Some(options))
            .await?
            .into_iter()
            .filter_map(|container| container.image_id)
            .collect::<HashSet<_>>();
        let mut results = Vec::with_capacity(references.len());
        for (reference, expected) in references {
            // Held while a removal may take a retention name, so a sweep of peer pulls'
            // staging names never sees one that is about to go.
            let _retention = self.docker.peer_pulls.retention().lock().await;
            let outcome = match self.docker.client.inspect_image(reference).await {
                Ok(image) if expected.is_some() && image.id != *expected => continue,
                Ok(image) if image.id.as_ref().is_some_and(|id| in_use.contains(id)) => {
                    ImageRemovalOutcome::InUse
                }
                Ok(_) => match self
                    .docker
                    .client
                    .remove_image(reference, None::<RemoveImageOptions>, None)
                    .await
                {
                    Ok(_) => ImageRemovalOutcome::Removed,
                    Err(error) => refusal(error),
                },
                Err(error) => refusal(error),
            };
            results.push(ImageRemoval {
                reference: reference.clone(),
                outcome,
            });
        }
        Ok(ImagesRemoved { results })
    }
}

/// Retention tags in `repository` to remove, newest kept. Images a Container uses,
/// or whose use Docker did not count, are neither kept nor removed. Only an exact
/// retention name counts: an ordinary tag such as `repo:ployz-sha256-staging` is a
/// user's, whatever it starts with.
pub(super) fn superseded(
    images: &[ImageSummary],
    repository: &str,
    pressure: bool,
    now: i64,
) -> Vec<String> {
    let prefix = format!("{repository}{RETENTION_TAG}");
    let mut unused = images
        .iter()
        .filter(|image| image.containers == 0)
        .flat_map(|image| {
            image
                .repo_tags
                .iter()
                .filter(|tag| {
                    tag.starts_with(&prefix) && ployz_core::retained_digest(tag).is_some()
                })
                .map(|tag| (image.last_tagged, tag))
        })
        .collect::<Vec<_>>();
    // Newest first; an unknown tag time sorts oldest.
    unused.sort_by_key(|(tagged, _)| std::cmp::Reverse(*tagged));
    let keep = if pressure { KEEP_UNDER_PRESSURE } else { KEEP };
    unused
        .into_iter()
        .skip(keep)
        .filter(|(tagged, _)| pressure || tagged.is_some_and(|at| now - at > IDLE_SECONDS))
        .map(|(_, tag)| tag.clone())
        .collect()
}

fn swept(images: &[ImageSummary], pressure: bool, now: i64) -> Vec<String> {
    images
        .iter()
        .flat_map(|image| &image.repo_tags)
        .filter(|tag| ployz_core::retained_digest(tag).is_some())
        .filter_map(|tag| {
            tag.split_once(RETENTION_TAG)
                .map(|(repository, _)| repository)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .flat_map(|repository| superseded(images, repository, pressure, now))
        .collect()
}

/// `image` pinned to the digest it was pulled as: its own pin, else the one Docker
/// recorded for the pull.
fn pulled_pin(image: &str, repo_digests: &[String]) -> Option<String> {
    let digest = match ployz_core::ImageRef::new(image).digest {
        Some(digest) => digest,
        None => repo_digests.first()?.split_once('@')?.1,
    };
    Some(format!("{}@{digest}", ployz_core::image_repository(image)))
}

/// The other names of the image `retention` names, which go with it so its space frees:
/// a registry pull leaves the image under its tag or digest too. Empty when the image
/// has a name outside `retention`'s repository or is a Build's.
fn freed_with(retention: &str, repo_tags: &[String], repo_digests: &[String]) -> Vec<String> {
    let Some((repository, _)) = retention.split_once(RETENTION_TAG) else {
        return Vec::new();
    };
    // Docker lists a digest pull's name among its tags as well as its digests.
    let others = repo_tags
        .iter()
        .chain(repo_digests)
        .filter(|name| name.as_str() != retention)
        .cloned()
        .collect::<BTreeSet<_>>();
    if repository.starts_with(ployz_core::BUILD_REPOSITORY_PREFIX)
        || others
            .iter()
            .any(|name| ployz_core::image_repository(name) != repository)
    {
        return Vec::new();
    }
    others.into_iter().collect()
}

/// `references` less those naming a digest a Deploy holds or this daemon runs for itself:
/// removing the last name of a daemon pin a workload also pulled deletes the image.
fn unheld(references: Vec<String>, held: &BTreeSet<String>) -> Vec<String> {
    references
        .into_iter()
        .filter(|reference| {
            ployz_core::retained_digest(reference).is_none_or(|digest| {
                !held.contains(digest.as_str()) && !daemon_pin(digest.as_str())
            })
        })
        .collect()
}

fn daemon_pin(digest: &str) -> bool {
    crate::images::DAEMON
        .iter()
        .any(|pin| ployz_core::ImageRef::new(pin).digest == Some(digest))
}

fn orphaned(images: &[ImageSummary], services: &BTreeSet<String>, now: i64) -> Vec<String> {
    images
        .iter()
        .filter(|image| image.containers == 0)
        .filter(|image| image.last_tagged.is_some_and(|at| now - at > IDLE_SECONDS))
        .flat_map(|image| &image.repo_tags)
        .filter(|tag| {
            ployz_core::retained_digest(tag).is_some()
                && tag
                    .split_once(RETENTION_TAG)
                    .and_then(|(repository, _)| {
                        repository.strip_prefix(ployz_core::BUILD_REPOSITORY_PREFIX)
                    })
                    .is_some_and(|service| !services.contains(service))
        })
        .cloned()
        .collect()
}

/// What in a failed pull's output points at a full disk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DiskSign {
    /// Docker said the device is out of space.
    OutOfSpace,
    /// containerd failed writing a registry layer, which a full disk explains only
    /// when the Docker root has almost no free space left.
    LayerWrite,
}

/// The sign of a full disk in a failed pull, and what the pull printed; none for an error no full disk
/// explains, a registry's not-found answer among them, whatever its text says, so
/// the CLI names the missing image. A peer pull cut short also fails its layer
/// commit, so there only ENOSPC counts.
fn disk_sign(error: &Error) -> Option<(DiskSign, String)> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only a failed pull can be a full disk"
    )]
    let (message, layer_rule) = match error {
        Error::ImagePull(docker) if !crate::docker_image::is_not_found(docker) => {
            (docker.to_string(), true)
        }
        Error::PeerPull(printed) => (printed.clone(), false),
        _ => return None,
    };
    let sign = if message.contains(OUT_OF_SPACE) {
        DiskSign::OutOfSpace
    } else if layer_rule && LAYER_WRITES.iter().any(|write| message.contains(write)) {
        DiskSign::LayerWrite
    } else {
        return None;
    };
    Some((sign, message))
}

/// A registry or peer pull is the full disk, with Docker's error as its cause, when
/// Docker says the device is out of space, or when containerd failed writing a
/// registry layer with under [`DOCKER_ROOT_NEARLY_FULL_BYTES`] free: it then fails with
/// whatever call ran out. Each space is a directory and its free bytes. The disk
/// named is the fullest of `stores` the error wrote under, else `docker_root`; a
/// store it never wrote under may not be the one in use. Any other failure stays
/// itself.
fn pull_failure(
    error: Error,
    docker_root: Option<(String, u64)>,
    stores: &[(String, u64)],
) -> Error {
    let Some((sign, message)) = disk_sign(&error) else {
        return error;
    };
    let written = stores
        .iter()
        .filter(|(dir, _)| writes_under(&message, dir))
        .min_by_key(|(_, free_bytes)| *free_bytes)
        .cloned();
    match written.or(docker_root) {
        Some((dir, free_bytes))
            if sign == DiskSign::OutOfSpace || free_bytes < DOCKER_ROOT_NEARLY_FULL_BYTES =>
        {
            Error::DiskFull {
                full: DiskFull { dir, free_bytes },
                source: if let Error::ImagePull(docker) = error {
                    Box::new(docker)
                } else {
                    Box::new(error)
                },
            }
        }
        _ => error,
    }
}

/// Whether `message` names a path under `dir`: `dir/` where a path starts, so that
/// `/mnt/data/var/lib/containerd/…` is not under `/var/lib/containerd`.
fn writes_under(message: &str, dir: &str) -> bool {
    let needle = format!("{dir}/");
    message.match_indices(&needle).any(|(at, _)| {
        message[..at]
            .chars()
            .next_back()
            .is_none_or(|before| before.is_whitespace() || matches!(before, '"' | '\'' | '(' | '='))
    })
}

/// The routable ports among Docker's exposed-port keys, in order and without repeats.
fn exposed_ports(keys: Vec<String>) -> Vec<ExposedPort> {
    let mut ports = keys
        .iter()
        .filter_map(|key| ExposedPort::from_docker(key))
        .collect::<Vec<_>>();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// When a sweep keeps only the newest image of each Service. A sweep before a Build
/// frees cache also counts a disk under that Build's floor, so Images go first.
pub(crate) enum SweepPressure {
    Fifth,
    BuildFloor(ployz_build::CacheFloor),
}

fn under_pressure(space: Option<DiskSpace>) -> bool {
    space.is_some_and(|space| {
        u128::from(space.free_bytes) * 100
            < u128::from(space.total_bytes) * u128::from(PRESSURE_FREE_PERCENT)
    })
}

fn refusal(error: DockerError) -> ImageRemovalOutcome {
    match classify(&error) {
        Status::Absent => ImageRemovalOutcome::NotFound,
        Status::Conflict => ImageRemovalOutcome::InUse,
        Status::Unchanged | Status::Other => ImageRemovalOutcome::Failed {
            message: ployz_core::error_chain::inline(&error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_image_is_kept_under_its_repository_whatever_tag_the_pin_names() {
        let hex = "1".repeat(64);
        for (image, kept) in [
            (
                format!("redis:7-alpine@sha256:{hex}"),
                format!("redis:ployz-sha256-{hex}"),
            ),
            (
                format!("example.test/api@sha256:{hex}"),
                format!("example.test/api:ployz-sha256-{hex}"),
            ),
            (
                format!("localhost:5000/api@sha256:{hex}"),
                format!("localhost:5000/api:ployz-sha256-{hex}"),
            ),
            (
                format!("localhost:5000/api:v1@sha256:{hex}"),
                format!("localhost:5000/api:ployz-sha256-{hex}"),
            ),
        ] {
            let tag = ployz_core::retention_tag(&image).unwrap();
            assert_eq!(tag, kept);
            assert!(ployz_core::is_image_reference(&tag), "{tag}");
        }
    }

    const NOW: i64 = 100 * 24 * 60 * 60;
    const DAY: i64 = 24 * 60 * 60;

    /// The 64 lowercase hex characters that stand for `label` in a retention name.
    fn hex(label: &str) -> String {
        let hex = label
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("{hex:0<64}")
    }

    /// An image `label` keeps under its retention name in `ployz-build/web`.
    fn image(label: &str, days_ago: Option<i64>, containers: i64) -> ImageSummary {
        ImageSummary {
            id: format!("sha256:{label}"),
            repo_tags: vec![format!("ployz-build/web:ployz-sha256-{}", hex(label))],
            created: 0,
            size: 1,
            containers,
            platforms: Vec::new(),
            last_tagged: days_ago.map(|days| NOW - days * DAY),
        }
    }

    /// The labels of the images whose retention names Image Cleanup removes.
    fn removed(images: &[ImageSummary], pressure: bool) -> Vec<String> {
        superseded(images, "ployz-build/web", pressure, NOW)
            .into_iter()
            .map(|tag| {
                let image = images
                    .iter()
                    .find(|image| image.repo_tags.contains(&tag))
                    .unwrap();
                image.id.trim_start_matches("sha256:").to_owned()
            })
            .collect()
    }

    #[test]
    fn exposed_ports_keep_tcp_and_udp_and_drop_the_rest() {
        let ports = exposed_ports(vec![
            "8080/tcp".into(),
            "80/tcp".into(),
            "53/udp".into(),
            "80/tcp".into(),
            "132/sctp".into(),
            "junk".into(),
        ]);
        let ports = ports
            .iter()
            .map(|port| (port.port.get(), port.protocol))
            .collect::<Vec<_>>();
        assert_eq!(
            ports,
            [
                (53, ployz_core::TransportProtocol::Udp),
                (80, ployz_core::TransportProtocol::Tcp),
                (8080, ployz_core::TransportProtocol::Tcp),
            ]
        );
    }

    /// Tag pulls and Publish deliveries write retention names too, so they count toward a
    /// repository's keep-3 and push older pinned images out of it. An image a Container
    /// uses still stays, however far out of the newest three it falls.
    #[test]
    fn an_image_a_container_uses_stays_when_newer_retention_names_push_it_out() {
        let images = [
            image("pinned", Some(60), 1),
            image("tag-a", Some(10), 0),
            image("tag-b", Some(11), 0),
            image("tag-c", Some(12), 0),
            image("tag-d", Some(13), 0),
        ];

        for pressure in [false, true] {
            let removed = removed(&images, pressure);
            assert!(!removed.contains(&"pinned".to_owned()), "{removed:?}");
            assert!(removed.contains(&"tag-d".to_owned()), "{removed:?}");
        }
    }

    #[test]
    fn keeps_three_unused_and_removes_older_idle_ones() {
        let images = [
            image("running", Some(30), 1),
            image("uncounted", Some(30), -1),
            image("a", Some(1), 0),
            image("b", Some(2), 0),
            image("c", Some(3), 0),
            image("recent", Some(4), 0),
            image("old", Some(8), 0),
            image("unknown", None, 0),
        ];
        assert_eq!(removed(&images, false), ["old"]);
    }

    #[test]
    fn pressure_keeps_only_the_newest_unused() {
        let images = [
            image("running", Some(30), 1),
            image("a", Some(1), 0),
            image("b", Some(2), 0),
            image("unknown", None, 0),
        ];
        assert_eq!(removed(&images, true), ["b", "unknown"]);
    }

    #[test]
    fn ignores_other_repositories_and_tags() {
        let mut other = image("x", Some(90), 0);
        other.repo_tags = vec![
            format!("ployz-build/web-api:ployz-sha256-{}", hex("x")),
            "ployz-build/web:latest".into(),
        ];
        assert!(removed(&[other.clone(), other.clone(), other.clone(), other], true).is_empty());
    }

    /// Image Cleanup removes only an exact retention name, `ployz-sha256-` and 64
    /// lowercase hex characters. A user's tag that only starts like one stays, however
    /// old and unused.
    #[test]
    fn only_an_exact_retention_name_is_selected() {
        let tagged = |label: &str, tag: String| ImageSummary {
            repo_tags: vec![format!("ployz-build/web:ployz-sha256-{tag}")],
            ..image(label, Some(90), 0)
        };
        let images = [
            tagged("staging", "staging".into()),
            tagged("short", "a".repeat(63)),
            tagged("upper", "A".repeat(64)),
            tagged("long", "a".repeat(65)),
            tagged("newest", "b".repeat(64)),
        ];
        for pressure in [false, true] {
            assert!(removed(&images, pressure).is_empty(), "{pressure}");
        }
    }

    fn labels(images: &[ImageSummary], tags: Vec<String>) -> Vec<String> {
        tags.into_iter()
            .map(|tag| {
                let image = images
                    .iter()
                    .find(|image| image.repo_tags.contains(&tag))
                    .unwrap();
                image.id.trim_start_matches("sha256:").to_owned()
            })
            .collect()
    }

    /// An image a Deploy pulled from a registry carries a retention name in its own
    /// repository, so the sweep keeps each repository's newest unused images as it does a
    /// Build's, never one a Container uses, and never an image a user pulled.
    #[test]
    fn the_hourly_sweep_keeps_each_repositorys_newest_unused_images() {
        let pulled = |label: &str, days_ago, containers| ImageSummary {
            repo_tags: vec![
                format!("ghcr.io/acme/api:{label}"),
                format!("ghcr.io/acme/api:ployz-sha256-{}", hex(label)),
            ],
            ..image(label, Some(days_ago), containers)
        };
        let users = |label: &str| ImageSummary {
            repo_tags: vec![format!("postgres:{label}")],
            ..image(label, Some(90), 0)
        };
        let images = [
            image("a", Some(30), 0),
            image("b", Some(31), 0),
            image("c", Some(32), 0),
            image("d", Some(33), 0),
            image("e", Some(34), 0),
            image("running", Some(90), 1),
            pulled("r1", 1, 0),
            pulled("r2", 30, 0),
            pulled("r3", 31, 0),
            pulled("r4", 32, 0),
            pulled("r5", 33, 0),
            pulled("live", 90, 1),
            users("15"),
            users("16"),
            users("17"),
            users("18"),
        ];
        for (pressure, expected) in [
            (false, &["d", "e", "r4", "r5"][..]),
            (true, &["b", "c", "d", "e", "r2", "r3", "r4", "r5"][..]),
        ] {
            let mut swept = labels(&images, swept(&images, pressure, NOW));
            swept.sort();
            assert_eq!(swept, expected, "{pressure}");
        }
    }

    /// A superseded pull frees its space only when its tag and digest go with its
    /// retention name, but never a name that is a Build's or another repository's, and
    /// never a daemon pin a workload also pulled.
    #[test]
    fn a_superseded_pull_takes_its_other_names_in_its_repository() {
        let names = |strs: &[&str]| strs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let retention = |repository: &str, hex: &str| format!("{repository}:ployz-sha256-{hex}");
        let pulled = retention("ghcr.io/acme/api", &hex("x"));
        let caddy = ployz_core::ImageRef::new(crate::images::CADDY)
            .digest
            .unwrap()
            .trim_start_matches("sha256:")
            .to_owned();
        let cases = [
            (
                pulled.clone(),
                names(&["ghcr.io/acme/api:v1", &pulled, "ghcr.io/acme/api@sha256:1"]),
                names(&["ghcr.io/acme/api@sha256:1"]),
                names(&["ghcr.io/acme/api:v1", "ghcr.io/acme/api@sha256:1"]),
            ),
            (
                pulled.clone(),
                names(&[&pulled, "mirror.test/api:v1"]),
                Vec::new(),
                Vec::new(),
            ),
            (
                retention("ployz-build/web", &hex("b")),
                names(&["ployz-build/web:pending"]),
                Vec::new(),
                Vec::new(),
            ),
        ];
        assert!(unheld(vec![retention("caddy", &caddy)], &BTreeSet::new()).is_empty());
        for (retention, tags, digests, freed) in cases {
            assert_eq!(
                freed_with(&retention, &tags, &digests),
                freed,
                "{retention}"
            );
        }
    }

    #[test]
    fn a_pull_is_retained_under_the_digest_it_was_pulled_as() {
        let hex = hex("p");
        let recorded = [format!("ghcr.io/acme/api@sha256:{hex}")];
        let retained = format!("ghcr.io/acme/api:ployz-sha256-{hex}");
        for (image, digests) in [
            ("ghcr.io/acme/api:v1".to_owned(), &recorded[..]),
            (format!("ghcr.io/acme/api:v1@sha256:{hex}"), &[][..]),
        ] {
            let pin = pulled_pin(&image, digests).unwrap();
            assert_eq!(ployz_core::retention_tag(&pin), Some(retained.clone()));
        }
        assert_eq!(pulled_pin("ghcr.io/acme/api:v1", &[]), None);
    }

    fn orphaned_labels(images: &[ImageSummary], services: &[&str], held: &[&str]) -> Vec<String> {
        let services = services.iter().map(|name| (*name).to_owned()).collect();
        let held = held
            .iter()
            .map(|label| format!("sha256:{}", hex(label)))
            .collect();
        let mut removed = labels(images, unheld(orphaned(images, &services, NOW), &held));
        removed.sort();
        removed
    }

    #[test]
    fn an_orphaned_repository_loses_every_unused_image_idle_a_week() {
        let images = [
            image("a", Some(8), 0),
            image("b", Some(30), 0),
            image("c", Some(9), 0),
            image("d", Some(10), 0),
            image("recent", Some(6), 0),
            image("running", Some(30), 1),
            image("delivering", Some(30), 0),
            image("unknown", None, 0),
        ];
        assert_eq!(
            orphaned_labels(&images, &["api"], &["delivering"]),
            ["a", "b", "c", "d"]
        );
        assert!(orphaned_labels(&images, &["web"], &[]).is_empty());
        let mut live = labels(&images, swept(&images, false, NOW));
        live.sort();
        assert_eq!(live, ["b", "d", "delivering"]);
    }

    /// A Deploy names its built image as Build writes it, `docker.io/ployz-build/…`,
    /// while Docker lists the retention tag as `ployz-build/…`.
    #[test]
    fn a_digest_a_deploy_asked_for_is_held_however_the_deploy_spells_it() {
        let held = HeldDigests::default();
        held.hold(&format!(
            "docker.io/ployz-build/web@sha256:{}",
            hex("asked")
        ));
        let tag = |label: &str| format!("ployz-build/web:ployz-sha256-{}", hex(label));
        assert_eq!(
            unheld(vec![tag("asked"), tag("other")], &held.within(HOLD_SECONDS)),
            [tag("other")]
        );
    }

    #[test]
    fn pressure_starts_below_a_fifth_free() {
        let space = |free_bytes| {
            Some(DiskSpace {
                total_bytes: 100,
                free_bytes,
            })
        };
        assert!(under_pressure(space(19)));
        assert!(!under_pressure(space(20)));
        assert!(!under_pressure(None));
    }

    /// The deploy output for a pull that containerd failed mid-extract, as the
    /// Server reports `free_bytes` under its Docker root.
    fn failed_pull(free_bytes: u64) -> ployz_core::deploy_progress::Failure {
        let lchown = DockerError::DockerStreamError {
            error: "failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory".into(),
        };
        let error = pull_failure(
            Error::ImagePull(lchown),
            Some(("/var/lib/docker".into(), free_bytes)),
            &[],
        );
        ployz_core::deploy_progress::Failure::of(
            &ployz_core::ExecutionError::Machine {
                action: ployz_core::MachineAction::PullImage,
                error: ployz_core::RpcError::from(&error),
            },
            &[],
        )
    }

    #[test]
    fn a_pull_on_a_full_disk_names_the_disk_and_keeps_dockers_error() {
        let failure = failed_pull(48_000_000);
        assert_eq!(
            failure.reason,
            "The Server's disk is full: 48 MB free under /var/lib/docker. Free space there, then deploy again"
        );
        assert_eq!(
            failure.cause,
            [
                "Docker stream error: failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory"
            ]
        );
    }

    /// What a peer pull onto a full disk printed on Incus (#2875).
    const PEER_EXTRACT: &str = "failed to extract layer (application/vnd.oci.image.layer.v1.tar+gzip sha256:759e) to overlayfs as \"extract-570279893-IhHy sha256:4105\": mount callback failed on /var/lib/containerd/tmpmounts/containerd-mount82441223: write /var/lib/containerd/tmpmounts/containerd-mount82441223/usr/lib/libcrypto.so.3: no space left on device";

    /// The deploy output for a peer pull that failed with `printed`.
    fn failed_peer_pull(printed: &str, free_bytes: u64) -> ployz_core::deploy_progress::Failure {
        let error = pull_failure(
            Error::PeerPull(printed.into()),
            Some(("/var/lib/docker".into(), free_bytes)),
            &[],
        );
        ployz_core::deploy_progress::Failure::of(
            &ployz_core::ExecutionError::Machine {
                action: ployz_core::MachineAction::PullImage,
                error: ployz_core::RpcError::from(&error),
            },
            &[],
        )
    }

    #[test]
    fn a_peer_pull_on_a_full_disk_names_the_disk_and_keeps_its_error() {
        let failure = failed_peer_pull(PEER_EXTRACT, 0);
        assert_eq!(
            failure.reason,
            "The Server's disk is full: 0 MB free under /var/lib/docker. Free space there, then deploy again"
        );
        assert_eq!(
            failure.cause,
            [format!("peer image pull failed: {PEER_EXTRACT}")]
        );
    }

    #[test]
    fn a_peer_pull_that_fails_otherwise_stays_itself() {
        let failure = failed_peer_pull("manifest unknown", 0);
        assert_eq!(failure.reason, "pull image failed");
        assert_eq!(failure.cause, ["peer image pull failed: manifest unknown"]);
    }

    /// A peer's stream cut short fails the layer commit on a nearly full disk too:
    /// only ENOSPC names the disk for a peer pull.
    #[test]
    fn a_peer_pull_cut_short_on_a_nearly_full_disk_stays_itself() {
        let cut =
            "failed commit on ref \"layer-sha256:759e\": commit failed: unexpected commit digest";
        let failure = failed_peer_pull(cut, 800_000_000);
        assert_eq!(failure.reason, "pull image failed");
        assert_eq!(failure.cause, [format!("peer image pull failed: {cut}")]);
    }

    #[test]
    fn a_peer_pull_on_a_full_disk_answers_the_disk_it_ran_out_on() {
        let error = pull_failure(
            Error::PeerPull(PEER_EXTRACT.into()),
            Some(("/var/lib/docker".into(), 0)),
            &[],
        );
        let answered = ployz_core::RpcError::from(&error);
        assert_eq!(answered.code, ployz_core::RpcErrorCode::Internal);
        assert_eq!(
            answered.disk_full(),
            Some(DiskFull {
                dir: "/var/lib/docker".into(),
                free_bytes: 0,
            })
        );
    }

    /// Docker keeps images in containerd's store, which is often on another disk
    /// than the Docker root (#3155).
    #[test]
    fn a_pull_names_the_disk_that_ran_out_not_the_docker_roots() {
        let error = pull_failure(
            Error::ImagePull(streamed(
                "failed to copy: failed to send write: write /var/lib/containerd/io.containerd.content.v1.content/ingest/ab/data: no space left on device",
            )),
            Some(("/var/lib/docker".into(), 39_789_000_000)),
            &[("/var/lib/containerd".into(), 0)],
        );
        assert_eq!(
            ployz_core::RpcError::from(&error).disk_full(),
            Some(DiskFull {
                dir: "/var/lib/containerd".into(),
                free_bytes: 0,
            })
        );
    }

    /// containerd may keep its store elsewhere: a low `/var/lib/containerd` that the
    /// error never wrote under takes no blame.
    #[test]
    fn a_layer_write_names_no_disk_the_pull_did_not_write_to() {
        let error = pull_failure(
            Error::ImagePull(streamed(
                "failed to extract layer: failed to Lchown \"/srv/containerd/tmpmounts/m/shadow.mo\": no such file or directory",
            )),
            Some(("/var/lib/docker".into(), 50_000_000_000)),
            &[("/var/lib/containerd".into(), 500_000_000)],
        );
        assert!(matches!(error, Error::ImagePull(_)), "{error:?}");
    }

    #[test]
    fn a_store_moved_under_another_directory_is_not_the_default_one() {
        let error = pull_failure(
            Error::ImagePull(streamed(
                "failed to extract layer: failed to Lchown \"/mnt/data/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory",
            )),
            Some(("/var/lib/docker".into(), 50_000_000_000)),
            &[("/var/lib/containerd".into(), 500_000_000)],
        );
        assert!(matches!(error, Error::ImagePull(_)), "{error:?}");
    }

    #[test]
    fn a_layer_write_under_a_nearly_full_containerd_store_names_it() {
        let error = pull_failure(
            Error::ImagePull(streamed(
                "failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory",
            )),
            Some(("/var/lib/docker".into(), 50_000_000_000)),
            &[("/var/lib/containerd".into(), 500_000_000)],
        );
        assert_eq!(
            ployz_core::RpcError::from(&error).disk_full(),
            Some(DiskFull {
                dir: "/var/lib/containerd".into(),
                free_bytes: 500_000_000,
            })
        );
    }

    #[test]
    fn a_layer_write_is_a_full_disk_only_under_one_billion_free_bytes() {
        let write = "failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory";
        for (free_bytes, full) in [(999_999_999, true), (1_000_000_000, false)] {
            let error = pull_failure(
                Error::ImagePull(streamed(write)),
                Some(("/var/lib/docker".into(), free_bytes)),
                &[],
            );
            assert_eq!(
                matches!(error, Error::DiskFull { .. }),
                full,
                "{free_bytes}"
            );
        }
    }

    #[test]
    fn a_pull_with_free_space_keeps_dockers_error() {
        let failure = failed_pull(50_000_000_000);
        assert_eq!(failure.reason, "pull image failed");
        assert_eq!(
            failure.cause.last().map(String::as_str),
            Some(
                "Docker stream error: failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/shadow.mo\": no such file or directory"
            )
        );
    }

    #[test]
    fn a_missing_image_stays_missing_and_out_of_space_stays_a_full_disk() {
        let both = format!("{MANIFEST_UNKNOWN}: no space left on device");
        assert_eq!(
            reason(
                DockerError::DockerResponseServerError {
                    status_code: 404,
                    message: both,
                },
                0
            ),
            "Image ghcr.io/acme/missing:1 not found, or its registry needs credentials"
        );
        assert_eq!(
            reason(
                DockerError::DockerResponseServerError {
                    status_code: 500,
                    message: "write /var/lib/docker/tmp/GetImageBlob1: no space left on device"
                        .into(),
                },
                48_000_000
            ),
            "The Server's disk is full: 48 MB free under /var/lib/docker. Free space there, then deploy again"
        );
    }

    /// The reason a deploy shows for `error`, carried as the CLI carries a failed pull.
    fn reason(error: DockerError, free_bytes: u64) -> String {
        let error = pull_failure(
            Error::ImagePull(error),
            Some(("/var/lib/docker".into(), free_bytes)),
            &[],
        );
        ployz_core::deploy_progress::Failure::of(
            &ployz_core::ExecutionError::Machine {
                action: ployz_core::MachineAction::PullImage,
                error: ployz_core::RpcError::from(&error)
                    .pulling("ghcr.io/acme/missing:1", PullPolicy::Always),
            },
            &[],
        )
        .reason
    }

    fn streamed(error: &str) -> DockerError {
        DockerError::DockerStreamError {
            error: error.into(),
        }
    }

    #[test]
    fn a_streamed_registry_error_stays_itself_on_a_full_disk() {
        assert_eq!(
            reason(streamed(MANIFEST_UNKNOWN), 48_000_000),
            "pull image failed"
        );
    }

    #[test]
    fn docker_saying_the_disk_is_out_of_space_names_the_disk() {
        let out_of_space = "write /var/lib/docker/tmp/GetImageBlob1: no space left on device";
        let full = "The Server's disk is full: 48 MB free under /var/lib/docker. Free space there, then deploy again";
        assert_eq!(reason(streamed(out_of_space), 48_000_000), full);
        assert_eq!(
            reason(
                DockerError::DockerResponseServerError {
                    status_code: 500,
                    message: out_of_space.into(),
                },
                48_000_000
            ),
            full
        );
    }

    #[test]
    fn a_failed_layer_commit_on_a_full_disk_names_the_disk() {
        assert_eq!(
            reason(
                streamed(
                    "failed commit on ref \"layer-sha256:fd04\": commit failed: rename /var/lib/containerd/ingest/fd04/data: no such file or directory"
                ),
                74_000_000
            ),
            "The Server's disk is full: 74 MB free under /var/lib/docker. Free space there, then deploy again"
        );
    }

    /// A Docker that refuses the pull with a registry error in the pull's stream, as
    /// it does for a missing manifest, and never answers `docker info`.
    async fn images_whose_info_never_answers() -> Images {
        use axum::{
            Router,
            http::{Method, StatusCode, Uri},
        };

        let app = Router::new().fallback(|method: Method, uri: Uri| async move {
            if method == Method::POST && uri.path().ends_with("/images/create") {
                (StatusCode::OK, format!("{{\"status\":\"Pulling from acme/missing\"}}\n{{\"errorDetail\":{{\"message\":\"{MANIFEST_UNKNOWN}\"}},\"error\":\"{MANIFEST_UNKNOWN}\"}}\n"))
            } else {
                std::future::pending().await
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, app).into_future());
        // Bollard's default request timeout, as `LocalDocker::connect` uses.
        let docker = bollard::Docker::connect_with_http(
            &format!("http://{address}"),
            120,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        Images::new(LocalDocker::from_client(docker, format!("tcp://{address}")))
    }

    const MANIFEST_UNKNOWN: &str =
        "manifest for ghcr.io/acme/missing:1 not found: manifest unknown: manifest unknown";

    #[tokio::test]
    async fn a_pull_failure_does_not_wait_on_a_stalled_docker_info() {
        let images = images_whose_info_never_answers().await;
        let started = std::time::Instant::now();
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            images.pull_image(
                "ghcr.io/acme/missing:1",
                PullPolicy::Always,
                crate::docker_image::Credential::Auth(None),
            ),
        )
        .await
        .expect("the pull failure returns without waiting on docker info")
        .unwrap_err();
        // No full disk explains a missing manifest, so it never asks Docker at all.
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(
            matches!(&error, Error::ImagePull(DockerError::DockerStreamError { error }) if error == MANIFEST_UNKNOWN),
            "{error:?}"
        );
    }

    #[test]
    fn docker_refusals_map_to_removal_outcomes() {
        let refused = |status_code| {
            refusal(DockerError::DockerResponseServerError {
                status_code,
                message: "refused".into(),
            })
        };
        assert_eq!(refused(404), ImageRemovalOutcome::NotFound);
        assert_eq!(refused(409), ImageRemovalOutcome::InUse);
        assert!(matches!(refused(500), ImageRemovalOutcome::Failed { .. }));
    }
}
