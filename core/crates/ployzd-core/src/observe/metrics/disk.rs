use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

use bollard::{Docker, query_parameters::ListVolumesOptions};
use tokio::{
    sync::watch,
    time::{MissedTickBehavior, interval, timeout},
};

use super::zfs_usage::{ZfsUsage, ZfsUsageReader};
use crate::{
    dataset_layout::{Place, pool_of_root_parent},
    docker::{CONTAINERD_ROOT, containerd_store},
    observe::layout::StoreRoot,
};

const INTERVAL: Duration = Duration::from_secs(300);
const BLOCK_BYTES: u64 = 512;
const DOCKER_TIMEOUT: Duration = Duration::from_secs(10);
const SYSTEM_LOGS: &str = "/var/log";

/// Where the Machine's disk bytes went. A part is absent when it was not
/// measured, such as Volumes on a Machine without ZFS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DiskBreakdown {
    pub(super) total: u64,
    pub(super) free: u64,
    pub(super) volumes: Option<u64>,
    pub(super) mirror_slots: Option<u64>,
    pub(super) observe_store: Option<u64>,
    pub(super) images: Option<u64>,
    pub(super) build_cache: Option<u64>,
    pub(super) system_logs: Option<u64>,
    pub(super) unsplit_other: Option<u64>,
    pub(super) split_other: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FsBytes {
    pub(super) total: u64,
    /// What an unprivileged writer can still use; excludes reserved blocks.
    pub(super) available: u64,
}

pub(super) fn filesystem(path: &Path) -> Option<FsBytes> {
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let fragment = stat.fragment_size();
    Some(FsBytes {
        total: stat.blocks().checked_mul(fragment)?,
        available: stat.blocks_available().checked_mul(fragment)?,
    })
}

/// The Machine Pool's bytes, as far as they sit on the filesystem holding the
/// Observe Store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PoolBytes {
    /// No Pool lives on this filesystem: a Docker-only Machine, or a Pool on
    /// its own disks.
    Elsewhere,
    /// A Pool lives here, but `zfs list` gave no answer.
    Unknown,
    Measured {
        volumes: u64,
        mirror_slots: u64,
        /// Bytes the Pool can still take. Its backing file holds them on the
        /// filesystem already, so they are free space, not Other.
        free: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    OffThisFilesystem,
    Unknown,
    OnThisFilesystem(u64),
}

impl Part {
    fn bytes_on_this_filesystem(self) -> Option<u64> {
        match self {
            Self::OnThisFilesystem(bytes) => Some(bytes),
            Self::OffThisFilesystem | Self::Unknown => None,
        }
    }

    fn bytes_out_of_other(self) -> Option<u64> {
        match self {
            Self::OnThisFilesystem(bytes) => Some(bytes),
            Self::OffThisFilesystem => Some(0),
            Self::Unknown => None,
        }
    }
}

/// Whether a root-backed Pool's file shares the Observe Store's filesystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Elsewhere,
    Here,
    Unknown,
}

/// The last slow reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SlowReading {
    pub(super) pool: PoolBytes,
    pub(super) observe_store: Option<u64>,
    pub(super) images: Part,
    pub(super) build_cache: Part,
    pub(super) system_logs: Part,
}

impl Default for SlowReading {
    fn default() -> Self {
        Self {
            pool: PoolBytes::Unknown,
            observe_store: None,
            images: Part::Unknown,
            build_cache: Part::Unknown,
            system_logs: Part::Unknown,
        }
    }
}

/// Reads the slow disk sources every 5 min into `latest` until dropped. The first reading
/// comes at once; later ones start at a random point of the interval, so Machines booted
/// together don't walk their disks together.
pub(super) async fn run(
    store: StoreRoot,
    zfs: ZfsUsageReader,
    docker: Docker,
    pool_file: PathBuf,
    latest: watch::Sender<SlowReading>,
) {
    let mut ticks = interval(INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut image_root = None;
    let mut first = true;
    loop {
        ticks.tick().await;
        if std::mem::take(&mut first) {
            ticks.reset_after(INTERVAL.mul_f64(fastrand::f64()));
        }
        let usage = zfs.read().await;
        let images = images(&docker, &mut image_root).await;
        let caches = build_caches(&docker).await;
        let (store, pool_file) = (store.clone(), pool_file.clone());
        let read = tokio::task::spawn_blocking(move || {
            let placement = locate_pool(store.path(), &pool_file);
            let Ok(dev) = fs::metadata(store.path()).map(|meta| meta.dev()) else {
                return SlowReading {
                    pool: pool_bytes(&usage, placement),
                    ..SlowReading::default()
                };
            };
            SlowReading {
                pool: pool_bytes(&usage, placement),
                observe_store: allocated(store.path(), dev),
                images: images.map_or(Part::Unknown, |(root, bytes)| {
                    match placement_of(&root, dev) {
                        Placement::Here => Part::OnThisFilesystem(bytes),
                        Placement::Elsewhere => Part::OffThisFilesystem,
                        Placement::Unknown => Part::Unknown,
                    }
                }),
                build_cache: caches.map_or(Part::Unknown, |caches| cache_bytes(&caches, dev)),
                system_logs: match placement_of(Path::new(SYSTEM_LOGS), dev) {
                    Placement::Here => allocated(Path::new(SYSTEM_LOGS), dev)
                        .map_or(Part::Unknown, Part::OnThisFilesystem),
                    Placement::Elsewhere => Part::OffThisFilesystem,
                    Placement::Unknown => Part::Unknown,
                },
            }
        });
        match read.await {
            Ok(reading) => {
                latest.send_replace(reading);
            }
            Err(error) => tracing::warn!(%error, "disk usage task failed"),
        }
    }
}

/// A root-backed Pool sits in one file on the host root. When the Observe
/// Store shares that filesystem, the Pool's bytes are part of its total.
fn locate_pool(store: &Path, pool_file: &Path) -> Placement {
    let Ok(store_dev) = fs::metadata(store).map(|meta| meta.dev()) else {
        return Placement::Unknown;
    };
    placement_of(pool_file, store_dev)
}

/// A missing path is on no filesystem.
fn placement_of(path: &Path, dev: u64) -> Placement {
    match fs::metadata(path) {
        Ok(meta) if meta.dev() == dev => Placement::Here,
        Ok(_) => Placement::Elsewhere,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Placement::Elsewhere,
        Err(_) => Placement::Unknown,
    }
}

/// The Pool's free bytes come from its root dataset, which never mounts, so
/// `statvfs` cannot see them.
fn pool_bytes(usage: &ZfsUsage, placement: Placement) -> PoolBytes {
    match placement {
        Placement::Elsewhere => return PoolBytes::Elsewhere,
        Placement::Unknown => return PoolBytes::Unknown,
        Placement::Here => {}
    }
    let ZfsUsage::Measured(datasets) = usage else {
        return PoolBytes::Unknown;
    };
    let (mut volumes, mut mirror_slots, mut free) = (0_u64, 0_u64, None);
    for (name, usage) in datasets {
        match Place::in_any_pool(name) {
            place if place.writer_root().is_some() => {
                volumes = volumes.saturating_add(usage.referenced);
            }
            Place::Slot { .. } => mirror_slots = mirror_slots.saturating_add(usage.referenced),
            Place::Root(_) | Place::Trash(_) | Place::Outside => {}
        }
        if let Some(root) = pool_of_root_parent(name).and_then(|pool| datasets.get(pool)) {
            free = Some(free.unwrap_or(0_u64).saturating_add(root.available));
        }
    }
    let Some(free) = free else {
        return PoolBytes::Unknown;
    };
    PoolBytes::Measured {
        volumes,
        mirror_slots,
        free,
    }
}

/// Where Docker keeps its images, and their bytes as Docker counts them: each
/// layer once, unpacked plus, in the containerd store, its compressed content.
/// Docker reads the sizes from its own records rather than walking the files.
/// `root` keeps where Docker keeps its images once read, since only a dockerd restart moves it.
async fn images(docker: &Docker, root: &mut Option<PathBuf>) -> Option<(PathBuf, u64)> {
    if root.is_none() {
        let info = timeout(DOCKER_TIMEOUT, docker.info()).await.ok()?.ok()?;
        *root = Some(
            if info.driver_status.as_deref().is_some_and(containerd_store) {
                PathBuf::from(CONTAINERD_ROOT)
            } else {
                PathBuf::from(info.docker_root_dir?)
            },
        );
    }
    Some((root.clone()?, image_bytes(docker).await?))
}

/// Bollard can't encode `DataUsageOptions`' type list as a query, so the filter
/// goes on the URI itself: unfiltered, Docker would also size every container
/// and volume.
async fn image_bytes(docker: &Docker) -> Option<u64> {
    let only_images = docker.clone().with_request_modifier(|mut request| {
        let mut parts = request.uri().clone().into_parts();
        let filtered = parts.path_and_query.as_ref().and_then(|path| {
            http::uri::PathAndQuery::try_from(format!("{}?type=image", path.path())).ok()
        });
        if let Some(filtered) = filtered {
            parts.path_and_query = Some(filtered);
            if let Ok(uri) = http::Uri::from_parts(parts) {
                *request.uri_mut() = uri;
            }
        }
        request
    });
    let usage = match timeout(DOCKER_TIMEOUT, only_images.df(None)).await {
        Ok(Ok(usage)) => usage,
        Ok(Err(error)) => {
            tracing::debug!(%error, "cannot read Docker's image bytes");
            return None;
        }
        Err(_) => return None,
    };
    u64::try_from(usage.image_usage?.total_size?).ok()
}

async fn build_caches(docker: &Docker) -> Option<Vec<PathBuf>> {
    let listed = timeout(
        DOCKER_TIMEOUT,
        docker.list_volumes(None::<ListVolumesOptions>),
    )
    .await
    .ok()?
    .ok()?;
    Some(
        listed
            .volumes
            .unwrap_or_default()
            .into_iter()
            .filter(|volume| ployz_build::is_builder_cache(&volume.name))
            .map(|volume| PathBuf::from(volume.mountpoint))
            .collect(),
    )
}

fn cache_bytes(caches: &[PathBuf], dev: u64) -> Part {
    let mut total = None;
    for cache in caches {
        match placement_of(cache, dev) {
            Placement::Here => {}
            Placement::Elsewhere => continue,
            Placement::Unknown => return Part::Unknown,
        }
        let Some(bytes) = allocated(cache, dev) else {
            return Part::Unknown;
        };
        total = Some(total.unwrap_or(0_u64).saturating_add(bytes));
    }
    total.map_or(Part::OffThisFilesystem, Part::OnThisFilesystem)
}

fn allocated(root: &Path, dev: u64) -> Option<u64> {
    let mut total = 0_u64;
    let mut linked = std::collections::HashSet::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound && dir != root => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let (entry, meta) =
                match entry.and_then(|entry| entry.metadata().map(|meta| (entry, meta))) {
                    Ok(found) => found,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(_) => return None,
                };
            if meta.dev() != dev {
                continue;
            }
            if meta.is_dir() {
                dirs.push(entry.path());
            } else if meta.is_file() && (meta.nlink() < 2 || linked.insert(meta.ino())) {
                total = total.saturating_add(meta.blocks().saturating_mul(BLOCK_BYTES));
            }
        }
    }
    Some(total)
}

pub(super) fn breakdown(filesystem: FsBytes, slow: SlowReading) -> DiskBreakdown {
    let (volumes, mirror_slots, pool_used, pool_free) = match slow.pool {
        PoolBytes::Elsewhere => (None, None, Some(0), 0),
        PoolBytes::Unknown => (None, None, None, 0),
        PoolBytes::Measured {
            volumes,
            mirror_slots,
            free,
        } => (
            Some(volumes),
            Some(mirror_slots),
            Some(volumes.saturating_add(mirror_slots)),
            free,
        ),
    };
    let free = filesystem
        .available
        .saturating_add(pool_free)
        .min(filesystem.total);
    let unsplit_other = pool_used.zip(slow.observe_store).map(|(pool, store)| {
        filesystem
            .total
            .saturating_sub(free)
            .saturating_sub(pool)
            .saturating_sub(store)
    });
    let parts = [slow.images, slow.build_cache, slow.system_logs];
    let split_other = unsplit_other.and_then(|other| {
        parts.iter().try_fold(other, |left, part| {
            left.checked_sub(part.bytes_out_of_other()?)
        })
    });
    let measured = parts
        .iter()
        .filter_map(|part| part.bytes_on_this_filesystem())
        .fold(0, u64::saturating_add);
    let fits = measured <= unsplit_other.unwrap_or(filesystem.total.saturating_sub(free));
    let split = |part: Part| part.bytes_on_this_filesystem().filter(|_| fits);
    DiskBreakdown {
        total: filesystem.total,
        free,
        volumes,
        mirror_slots,
        observe_store: slow.observe_store,
        images: split(slow.images),
        build_cache: split(slow.build_cache),
        system_logs: split(slow.system_logs),
        unsplit_other,
        split_other,
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs};

    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::fs::MetadataExt,
    };

    use super::{
        DiskBreakdown, FsBytes, Part, Placement, PoolBytes, SlowReading, allocated, breakdown,
        image_bytes, locate_pool, pool_bytes,
    };
    use crate::{
        observe::metrics::zfs_usage::{DatasetUsage, ZfsUsage, ZfsUsageGap},
        test_dir::TestDir,
    };

    const GIB: u64 = 1 << 30;

    fn filesystem(total: u64, available: u64) -> FsBytes {
        FsBytes { total, available }
    }

    fn parts_sum(disk: &DiskBreakdown) -> u64 {
        disk.free
            + disk.volumes.unwrap_or(0)
            + disk.mirror_slots.unwrap_or(0)
            + disk.observe_store.unwrap_or(0)
            + disk.unsplit_other.unwrap_or(0)
    }

    fn split_sum(disk: &DiskBreakdown) -> u64 {
        disk.free
            + disk.volumes.unwrap_or(0)
            + disk.mirror_slots.unwrap_or(0)
            + disk.observe_store.unwrap_or(0)
            + disk.images.unwrap_or(0)
            + disk.build_cache.unwrap_or(0)
            + disk.system_logs.unwrap_or(0)
            + disk.split_other.unwrap_or(0)
    }

    /// Datasets as `(name, referenced, available)`.
    fn listing(datasets: &[(&str, u64, u64)]) -> ZfsUsage {
        ZfsUsage::Measured(
            datasets
                .iter()
                .map(|(name, referenced, available)| {
                    (
                        (*name).to_owned(),
                        DatasetUsage {
                            referenced: *referenced,
                            refquota: None,
                            available: *available,
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        )
    }

    #[test]
    fn only_a_volumes_root_and_slots_are_counted_under_any_pool() {
        for (dataset, volume, slot) in [
            ("ployz/ployz/prod_db", Some("prod_db"), false),
            ("ployz/ployz-mirror/prod_db", None, true),
            ("ployz/ployz-mirror/prod_db/fs", None, true),
            ("ployz", None, false),
            ("ployz/ployz", None, false),
            ("ployz/ployz/db/child", None, false),
            ("ployz/elsewhere", None, false),
        ] {
            let place = crate::dataset_layout::Place::in_any_pool(dataset);
            assert_eq!(place.writer_root(), volume, "{dataset}");
            assert_eq!(
                matches!(place, crate::dataset_layout::Place::Slot { .. }),
                slot,
                "{dataset}"
            );
        }
    }

    #[test]
    fn a_root_backed_pool_splits_into_volumes_slots_store_and_other_that_sum_to_the_total() {
        let usage = listing(&[
            ("ployz", 100, 10 * GIB),
            ("ployz/ployz", 200, 10 * GIB),
            ("ployz/ployz/prod_db", 3 * GIB, GIB),
            ("ployz/ployz/prod_cache", GIB, GIB),
            ("ployz/ployz-mirror/prod_web", 2 * GIB, 10 * GIB),
            ("ployz/ployz-mirror/prod_web/fs", GIB, 10 * GIB),
        ]);
        let pool = pool_bytes(&usage, Placement::Here);
        assert_eq!(
            pool,
            PoolBytes::Measured {
                volumes: 4 * GIB,
                mirror_slots: 3 * GIB,
                free: 10 * GIB,
            }
        );

        // The Pool's backing file holds 20 GiB of the root's 100 GiB.
        let disk = breakdown(
            filesystem(100 * GIB, 30 * GIB),
            SlowReading {
                pool,
                observe_store: Some(GIB),
                ..SlowReading::default()
            },
        );
        assert_eq!(disk.free, 40 * GIB, "the Pool's free bytes are free");
        assert_eq!(disk.unsplit_other, Some(52 * GIB));
        assert_eq!(parts_sum(&disk), disk.total);
    }

    #[test]
    fn a_nested_dataset_named_ployz_lends_its_parent_no_free_bytes() {
        let usage = listing(&[
            ("ployz", 100, 10 * GIB),
            ("ployz/ployz", 200, 10 * GIB),
            ("tank", 100, 50 * GIB),
            ("tank/apps", 100, 50 * GIB),
            ("tank/apps/ployz", 100, 50 * GIB),
        ]);
        assert_eq!(
            pool_bytes(&usage, Placement::Here),
            PoolBytes::Measured {
                volumes: 0,
                mirror_slots: 0,
                free: 10 * GIB,
            }
        );
    }

    #[test]
    fn a_docker_only_server_leaves_volumes_unmeasured_and_still_sums() {
        for usage in [
            ZfsUsage::Gap(ZfsUsageGap::NotInstalled),
            listing(&[("tank", 0, GIB), ("tank/ployz", 0, GIB)]),
        ] {
            let pool = pool_bytes(&usage, Placement::Elsewhere);
            assert_eq!(pool, PoolBytes::Elsewhere);
            let disk = breakdown(
                filesystem(100 * GIB, 30 * GIB),
                SlowReading {
                    pool,
                    observe_store: Some(GIB),
                    ..SlowReading::default()
                },
            );
            assert_eq!(
                disk,
                DiskBreakdown {
                    total: 100 * GIB,
                    free: 30 * GIB,
                    volumes: None,
                    mirror_slots: None,
                    observe_store: Some(GIB),
                    images: None,
                    build_cache: None,
                    system_logs: None,
                    unsplit_other: Some(69 * GIB),
                    split_other: None,
                }
            );
        }
    }

    #[test]
    fn an_unanswered_zfs_leaves_volumes_and_other_unmeasured() {
        let measured = listing(&[("ployz", 0, GIB), ("ployz/ployz", 0, GIB)]);
        for (usage, placement) in [
            (ZfsUsage::Gap(ZfsUsageGap::TimedOut), Placement::Here),
            (measured, Placement::Unknown),
            (listing(&[("ployz", 0, GIB)]), Placement::Here),
        ] {
            let disk = breakdown(
                filesystem(100 * GIB, 30 * GIB),
                SlowReading {
                    pool: pool_bytes(&usage, placement),
                    observe_store: Some(GIB),
                    images: Part::OnThisFilesystem(GIB),
                    build_cache: Part::OnThisFilesystem(GIB),
                    system_logs: Part::OnThisFilesystem(GIB),
                },
            );
            assert_eq!((disk.volumes, disk.mirror_slots), (None, None));
            assert_eq!(disk.unsplit_other, None, "Other would swallow the Volumes");
            assert_eq!(disk.split_other, None, "the rest would swallow the Volumes");
            assert_eq!(disk.free, 30 * GIB);
        }
    }

    #[test]
    fn a_pool_file_beside_the_store_is_here_and_a_missing_one_is_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let pool_file = dir.path().join("machine-pool");
        assert_eq!(locate_pool(dir.path(), &pool_file), Placement::Elsewhere);
        fs::write(&pool_file, b"").unwrap();
        assert_eq!(locate_pool(dir.path(), &pool_file), Placement::Here);
        assert_eq!(
            locate_pool(&dir.path().join("no-store"), &pool_file),
            Placement::Unknown
        );
    }

    #[test]
    fn other_splits_into_images_build_cache_system_logs_and_the_rest() {
        let slow = |images, build_cache| SlowReading {
            pool: PoolBytes::Elsewhere,
            observe_store: Some(GIB),
            images,
            build_cache,
            system_logs: Part::OnThisFilesystem(4 * GIB),
        };
        let disk = breakdown(
            filesystem(100 * GIB, 30 * GIB),
            slow(Part::OnThisFilesystem(21 * GIB), Part::OffThisFilesystem),
        );
        assert_eq!(
            disk.unsplit_other,
            Some(69 * GIB),
            "older readers keep their Other"
        );
        assert_eq!(
            (
                disk.images,
                disk.build_cache,
                disk.system_logs,
                disk.split_other
            ),
            (Some(21 * GIB), None, Some(4 * GIB), Some(44 * GIB))
        );
        assert_eq!(parts_sum(&disk), disk.total);
        assert_eq!(split_sum(&disk), disk.total);

        let disk = breakdown(
            filesystem(100 * GIB, 30 * GIB),
            slow(Part::Unknown, Part::OnThisFilesystem(2 * GIB)),
        );
        assert_eq!(disk.images, None);
        assert_eq!(disk.split_other, None, "the rest would swallow the images");
        assert_eq!(disk.unsplit_other, Some(69 * GIB));

        let disk = breakdown(
            filesystem(100 * GIB, 30 * GIB),
            slow(Part::OnThisFilesystem(80 * GIB), Part::OffThisFilesystem),
        );
        assert_eq!(
            (disk.images, disk.system_logs, disk.split_other),
            (None, None, None),
            "parts read before a cleanup freed space outgrow Other"
        );
    }

    #[test]
    fn the_store_counts_nested_files_and_a_missing_store_is_unmeasured() {
        let dir = TestDir::new("ployzd-metrics-disk");
        let store = dir.0.join("store");
        let dev = fs::metadata(std::env::temp_dir()).unwrap().dev();
        assert_eq!(allocated(&store, dev), None);

        fs::create_dir_all(store.join("metrics/raw")).unwrap();
        let dev = fs::metadata(&store).unwrap().dev();
        assert_eq!(allocated(&store, dev), Some(0));
        fs::write(store.join("metrics/raw/2025100908"), vec![1; 64 * 1024]).unwrap();
        let counted = allocated(&store, dev).unwrap();
        assert!(counted >= 64 * 1024);
        fs::hard_link(
            store.join("metrics/raw/2025100908"),
            store.join("metrics/linked"),
        )
        .unwrap();
        assert_eq!(
            allocated(&store, dev),
            Some(counted),
            "a hard link is the same bytes"
        );
        assert_eq!(
            allocated(&store, dev + 1),
            Some(0),
            "files on another filesystem are not this one's"
        );
    }

    /// A real Docker 29 answer to `GET /system/df?type=image`, as a Server's lab
    /// read it.
    const DF_IMAGES: &str = r#"{"ImageUsage":{"ActiveCount":3,"TotalCount":12,"Reclaimable":1903456411,"TotalSize":5731763880}}"#;

    #[tokio::test]
    async fn images_are_asked_of_docker_by_type_and_read_from_its_answer() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let docker = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{DF_IMAGES}",
                DF_IMAGES.len()
            )
            .unwrap();
            request
        });
        let client = bollard::Docker::connect_with_http(
            &format!("http://{address}"),
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();

        assert_eq!(image_bytes(&client).await, Some(5_731_763_880));
        let request = docker.join().unwrap();
        assert!(request.contains("/system/df?type=image "), "{request}");
    }
}
