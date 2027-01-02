//! Images on this Machine: a deploy's registry pull, and Image Cleanup, which removes
//! the versions each Service no longer needs, as [`super::image_versions`] chooses them,
//! unforced, keeping any a Container uses.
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
    ContainerId, CopyRotation, DOCKER_ROOT_NEARLY_FULL_BYTES, DiskFull, DiskSpace, ExposedPort,
    ImageRemoval, ImageRemovalOutcome, ImageSummary, ImagesRemoved, MachineImages, Namespace,
    PullPolicy, RETENTION_TAG, ServiceId, labels,
};

use super::{
    Error, LocalDocker, MachineSpecStore, Status, classify, containerd_store,
    image_versions::{self, CleanupInputs, HOLD_SECONDS, ImageRun, Keep, ServiceKey},
    project_image,
};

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
    runs: std::sync::Arc<RunRecord>,
}

struct RunRecord {
    specs: MachineSpecStore,
    copies_recorded: tokio::sync::OnceCell<()>,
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

    fn release(&self, retention_tags: &[String]) {
        let mut held = self.0.lock().expect("held digests lock");
        for digest in retention_tags
            .iter()
            .filter_map(|tag| ployz_core::retained_digest(tag))
        {
            held.remove(digest.as_str());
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
    Known(HashMap<ServiceKey, String>),
    Unknown,
}

impl Images {
    pub(super) fn new(docker: LocalDocker, specs: MachineSpecStore) -> Self {
        Self {
            docker,
            held: HeldDigests::default(),
            runs: std::sync::Arc::new(RunRecord {
                specs,
                copies_recorded: tokio::sync::OnceCell::new(),
            }),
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

    async fn record_copies(&self) -> Result<(), Error> {
        let copies = self.copies().await?;
        let ids = copies.iter().map(|copy| copy.id).collect();
        let rotations = self.runs.specs.rotations(ids).await?;
        let now = chrono::Utc::now().timestamp();
        let runs = copies
            .into_iter()
            .filter(|copy| rotations.get(&copy.id) == Some(&CopyRotation::In))
            .map(|copy| ImageRun {
                service: copy.service,
                image: copy.image,
                ran_at: copy.created.saturating_mul(1000),
                after_gap: true,
                seen_at: now,
            })
            .collect();
        Ok(self.runs.specs.record_image_runs(runs).await?)
    }

    pub(crate) async fn record_copies_once(&self) -> Result<(), Error> {
        self.runs
            .copies_recorded
            .get_or_try_init(|| self.record_copies())
            .await?;
        Ok(())
    }

    pub(super) async fn record_went_in(&self, id: &ContainerId) {
        let recorded = async {
            self.record_copies_once().await?;
            let copy = self.docker.inspect(id).await?;
            let (Some(service), Some(image)) = (copy.labels().and_then(service_of), copy.image)
            else {
                return Ok(());
            };
            let now = chrono::Utc::now();
            let run = ImageRun {
                service,
                image: image.clone(),
                ran_at: now.timestamp_millis(),
                after_gap: false,
                seen_at: now.timestamp(),
            };
            self.runs.specs.record_image_runs(vec![run]).await?;
            let names = self.docker.client.inspect_image(&image).await?.repo_tags;
            self.held.release(&names.unwrap_or_default());
            Ok::<_, Error>(())
        };
        if let Err(error) = recorded.await {
            tracing::warn!(container = %id, error = %ployz_core::error_chain::inline(&error), "could not record the image a copy runs");
        }
    }

    async fn copies(&self) -> Result<Vec<ManagedCopy>, Error> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        Ok(self
            .docker
            .client
            .list_containers(Some(options))
            .await?
            .into_iter()
            .filter_map(|container| {
                Some(ManagedCopy {
                    id: ContainerId::parse(container.id?).ok()?,
                    service: service_of(&container.labels?)?,
                    image: container.image_id?,
                    created: container.created?,
                })
            })
            .collect())
    }

    /// The filesystem that holds this Docker's images, which containerd's store may keep
    /// apart from the Docker root and its build cache. `None` when it can't be measured.
    async fn disk(&self) -> Option<ImageDisk> {
        let info = self.docker.client.info().await.ok()?;
        let docker_root = info.docker_root_dir?;
        let root = if info.driver_status.as_deref().is_some_and(containerd_store)
            && std::path::Path::new(CONTAINERD_ROOT).exists()
        {
            CONTAINERD_ROOT.to_owned()
        } else {
            docker_root.clone()
        };
        let device =
            |path: &str| std::os::unix::fs::MetadataExt::dev(&std::fs::metadata(path).ok()?).into();
        let image_device: Option<u64> = device(&root);
        Some(ImageDisk {
            holds_build_cache: image_device.is_some() && image_device == device(&docker_root),
            root,
        })
    }

    pub(crate) async fn short_of_space(&self) -> bool {
        self.disk()
            .await
            .and_then(|disk| disk.space())
            .is_some_and(image_versions::short_of_space)
    }

    /// Remove the old versions of Services whose images are in `repositories`, and of every
    /// Service when the disk is short of space.
    ///
    /// # Errors
    ///
    /// Returns when Docker cannot list images or Containers; per-reference failures
    /// are results.
    pub async fn prune_images(&self, repositories: &[String]) -> Result<ImagesRemoved, Error> {
        if repositories.is_empty() {
            return Ok(ImagesRemoved::default());
        }
        self.clean(
            &ClusterServices::Unknown,
            &SweepPressure::Reserve,
            Some(repositories),
        )
        .await
    }

    /// Whether a pull of `image` as `policy` asks may download it.
    pub(crate) async fn may_download(&self, image: &str, policy: PullPolicy) -> bool {
        match policy {
            PullPolicy::Never => false,
            PullPolicy::Always => true,
            PullPolicy::Missing => self.docker.client.inspect_image(image).await.is_err(),
        }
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
        pressure: &SweepPressure,
    ) -> Result<ImagesRemoved, Error> {
        self.clean(services, pressure, None).await
    }

    async fn clean(
        &self,
        services: &ClusterServices,
        pressure: &SweepPressure,
        repositories: Option<&[String]>,
    ) -> Result<ImagesRemoved, Error> {
        self.record_copies_once().await?;
        self.record_copies().await?;
        let now = chrono::Utc::now().timestamp();
        let mut images = self.list_images(None, false).await?.images;
        let listed: HashSet<String> = images.iter().map(|image| image.id.clone()).collect();
        images.retain(|image| {
            image
                .repo_tags
                .iter()
                .any(|tag| ployz_core::retained_digest(tag).is_some())
        });
        for image in &mut images {
            image.last_tagged = self.last_tagged(&image.id).await?;
        }
        let (seen, names) = match services {
            ClusterServices::Unknown => (None, None),
            ClusterServices::Known(services) => {
                let here = self.copies().await?.into_iter().map(|copy| copy.service);
                (
                    Some(services.keys().cloned().chain(here).collect()),
                    Some(services.values().cloned().collect::<BTreeSet<_>>()),
                )
            }
        };
        let runs = self.runs.specs.mark_seen_and_list_runs(seen, now).await?;
        let gone: BTreeSet<_> = runs
            .iter()
            .filter(|run| !listed.contains(&run.image))
            .map(|run| run.image.clone())
            .collect();
        self.runs
            .specs
            .forget_image_runs(gone.into_iter().collect())
            .await?;
        let in_use = self.in_use().await?;
        let inputs = CleanupInputs {
            images: &images,
            in_use: &in_use,
            runs: &runs,
            service_names: names.as_ref(),
            now,
        };
        let mut surplus = inputs.surplus(Keep::History);
        if let Some(repositories) = repositories {
            surplus.retain(|tag| {
                repositories
                    .iter()
                    .any(|repository| ployz_core::image_repository(tag) == repository)
            });
        }
        let disk = self.disk().await;
        let plan = disk
            .as_ref()
            .and_then(|disk| pressure.on(disk.space()?, disk));
        let mut removed = self.remove_unheld(surplus).await?;
        let (Some(disk), Some(plan)) = (disk, plan) else {
            return Ok(removed);
        };
        for keep in plan.keep_steps {
            for tag in inputs.surplus(*keep) {
                if disk
                    .space()
                    .is_none_or(|space| space.free_bytes >= plan.target_free_bytes)
                {
                    return Ok(removed);
                }
                let one = self.remove_unheld(vec![tag]).await?;
                removed.results.extend(one.results);
            }
        }
        Ok(removed)
    }

    async fn in_use(&self) -> Result<HashSet<String>, Error> {
        let options = ListContainersOptionsBuilder::default().all(true).build();
        Ok(self
            .docker
            .client
            .list_containers(Some(options))
            .await?
            .into_iter()
            .filter_map(|container| container.image_id)
            .collect())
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
        let in_use = self.in_use().await?;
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

struct ManagedCopy {
    id: ContainerId,
    service: ServiceKey,
    image: String,
    /// Unix seconds.
    created: i64,
}

fn service_of(labels: &HashMap<String, String>) -> Option<ServiceKey> {
    Some(ServiceKey::new(
        Namespace::parse(labels.get(labels::NAMESPACE)?).ok()?,
        ServiceId::parse(labels.get(labels::SERVICE_ID)?).ok()?,
    ))
}

struct ImageDisk {
    root: String,
    holds_build_cache: bool,
}

impl ImageDisk {
    fn space(&self) -> Option<DiskSpace> {
        let (total_bytes, free_bytes) = crate::host_capacity::filesystem_space(&self.root).ok()?;
        Some(DiskSpace {
            total_bytes,
            free_bytes,
        })
    }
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

pub(crate) enum SweepPressure {
    Reserve,
    BuildFloor(ployz_build::CacheFloor),
}

struct ReclaimPlan {
    target_free_bytes: u64,
    keep_steps: &'static [Keep],
}

impl SweepPressure {
    fn on(&self, space: DiskSpace, disk: &ImageDisk) -> Option<ReclaimPlan> {
        let reserve = image_versions::short_of_space(space)
            .then(|| image_versions::cleanup_target_free_bytes(space.total_bytes));
        match self {
            Self::Reserve => reserve.map(|target_free_bytes| ReclaimPlan {
                target_free_bytes,
                keep_steps: &[Keep::Three, Keep::Previous],
            }),
            Self::BuildFloor(floor) => floor
                .bytes(space.total_bytes)
                .filter(|floor| disk.holds_build_cache && space.free_bytes < *floor)
                .max(reserve)
                .map(|target_free_bytes| ReclaimPlan {
                    target_free_bytes,
                    keep_steps: &[Keep::Three],
                }),
        }
    }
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

    /// The 64 lowercase hex characters that stand for `label` in a retention name.
    fn hex(label: &str) -> String {
        let hex = label
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!("{hex:0<64}")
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
        held.release(&["ployz-build/web:pending".to_owned(), tag("asked")]);
        assert!(held.within(HOLD_SECONDS).is_empty());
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
        let root = std::env::temp_dir().join(format!(
            "ployzd-stalled-info-{}",
            ployz_core::MachineId::random()
        ));
        Images::new(
            LocalDocker::from_client(docker, format!("tcp://{address}")),
            MachineSpecStore::open(root.join("machine.db"))
                .await
                .unwrap(),
        )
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
