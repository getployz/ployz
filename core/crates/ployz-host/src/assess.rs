//! What stops Ployz on a host, from its facts alone.

use std::{convert::Infallible, path::Path};

use ployz_build::{MINIMUM_BUILDX, MINIMUM_DOCKER_API, MINIMUM_DOCKER_RELEASE};
use ployz_core::probe_document::{
    Assessment, Blocker, BlockerCode, CgroupVersion, Disk, DiskRole, DockerFacts, DockerOrigin,
    DockerStep, Filesystem, HostFacts, OsRelease, PackageSystem, ZfsEligibility, ZfsTarget,
};

use super::docker::{DISTRO_BUILDX_DEB, DISTRO_BUILDX_RPM, at_least, has_distro_engine};
use super::zfs_route::{RouteStop, choose};

const GIB: u64 = 1024 * 1024 * 1024;
/// Below AWS's and most providers' 8 GB root disks, which hold 7.45 GiB.
const MINIMUM_DISK_BYTES: u64 = 7 * GIB;
pub const ZFS_SMOKE_BYTES: u64 = 128 * 1024 * 1024;

/// The Docker blockers `--replace-docker` clears when Docker came from a package.
const REPLACEABLE: [BlockerCode; 3] = [
    BlockerCode::DockerTooOld,
    BlockerCode::BuildxTooOld,
    BlockerCode::DockerContainerdStoreOff,
];

#[must_use]
pub fn assess(facts: &HostFacts) -> Assessment {
    let mut blockers = docker_blockers(&facts.docker, &facts.os);
    let docker_fix = docker_fix(&facts.docker, &blockers);
    if !facts.systemd {
        blockers.push(Blocker::new(
            BlockerCode::NoSystemd,
            "Ployz requires systemd",
        ));
    }
    blockers.extend(disk_blocker(facts.disks.as_deref().unwrap_or_default()));
    let mut warnings = Vec::new();
    if matches!(
        facts.cgroup,
        Some(CgroupVersion::V1 | CgroupVersion::Hybrid)
    ) {
        warnings.push(Blocker::new(
            BlockerCode::CgroupV1,
            "This Server uses cgroup v1. Ployz expects cgroup v2, so container limits may not apply.",
        ));
    }
    Assessment {
        blockers,
        warnings,
        zfs: zfs_eligibility(facts),
        docker_fix,
    }
}

#[must_use]
pub fn disk_blocker(disks: &[Disk]) -> Option<Blocker> {
    let root = disks
        .iter()
        .find(|disk| matches!(disk.role, DiskRole::Root { .. }))?;
    (root.size_bytes < MINIMUM_DISK_BYTES).then(|| {
        Blocker::new(
            BlockerCode::DiskTooSmall,
            format!(
                "Disk is {} GiB. Ployz needs {} GiB.",
                root.size_bytes / GIB,
                MINIMUM_DISK_BYTES / GIB
            ),
        )
    })
}

#[must_use]
pub fn device_blocker(disks: &[Disk], device: &Path) -> Option<Blocker> {
    (!disks.iter().any(|disk| Path::new(&disk.path) == device && matches!(disk.role, DiskRole::Empty)))
        .then(|| Blocker::new(BlockerCode::DeviceNotEmpty, format!("{} is not an empty whole disk; partitions, filesystems and mounted disks cannot be used", device.display())))
}

/// Every reason Ployz can't use `docker` on `os`, each naming its fix. A host without Docker has
/// none.
#[must_use]
pub fn docker_blockers(docker: &DockerFacts, os: &OsRelease) -> Vec<Blocker> {
    let DockerFacts::Present {
        version,
        api,
        buildx,
        containerd_store,
        error,
        origin,
        ..
    } = docker
    else {
        // Install starts a socket-activated Docker with its first command.
        return match docker {
            DockerFacts::Stopped => vec![Blocker::new(
                BlockerCode::DockerStopped,
                "Docker is installed but not running. Start it (systemctl start docker) and run this again.",
            )],
            DockerFacts::Absent | DockerFacts::SocketActivated | DockerFacts::Present { .. } => {
                Vec::new()
            }
        };
    };
    let mut blockers = Vec::new();
    if !at_least(api, MINIMUM_DOCKER_API) {
        blockers.push(Blocker::new(
            BlockerCode::DockerTooOld,
            too_old_docker(version, origin.as_ref(), os),
        ));
    }
    if let Some(error) = error {
        blockers.push(Blocker::new(BlockerCode::DockerUnreadable, error.clone()));
    }
    if let Some(buildx) = buildx.as_deref()
        && !at_least(buildx.trim_start_matches('v'), MINIMUM_BUILDX)
    {
        let engine_goes = blockers
            .iter()
            .any(|blocker| blocker.code == BlockerCode::DockerTooOld);
        blockers.push(Blocker::new(
            BlockerCode::BuildxTooOld,
            too_old_buildx(buildx, origin.as_ref(), engine_goes),
        ));
    }
    if *containerd_store == Some(false) {
        blockers.push(Blocker::new(
            BlockerCode::DockerContainerdStoreOff,
            r#"Docker isn't using the containerd image store, which Ployz needs to build and move images between Servers. Turn it on in /etc/docker/daemon.json ("features": {"containerd-snapshotter": true}) and restart Docker."#,
        ));
    }
    blockers
}

fn too_old_docker(version: &str, origin: Option<&DockerOrigin>, os: &OsRelease) -> String {
    let needs = format!("Ployz needs Docker {MINIMUM_DOCKER_RELEASE} or newer");
    match origin {
        Some(DockerOrigin::Package { system, distro, .. }) if has_distro_engine(distro) => {
            let engine = distro
                .iter()
                .find(|package| has_distro_engine(std::slice::from_ref(package)))
                .map_or("docker", String::as_str);
            format!(
                "Docker {version} from {}'s {engine} package is too old: {needs}. Remove it ({}) and run this again so Ployz installs Docker's own.",
                os.name,
                remove_command(*system, distro),
            )
        }
        Some(DockerOrigin::Package { .. }) => format!(
            "Docker {version} is too old: {needs}. Upgrade it from Docker's repository and run this again."
        ),
        Some(DockerOrigin::Snap) => format!(
            "Docker {version} is a snap, which Ployz can't replace, and it's too old: {needs}. Remove it (sudo snap remove docker) and run this again so Ployz installs Docker."
        ),
        Some(DockerOrigin::Unpackaged) | None => format!(
            "Docker {version} is too old: {needs}. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one."
        ),
    }
}

fn too_old_buildx(buildx: &str, origin: Option<&DockerOrigin>, engine_goes: bool) -> String {
    let (major, minor) = MINIMUM_BUILDX;
    let needs = format!("Ployz needs Buildx {major}.{minor} or newer");
    match origin.and_then(distro_buildx) {
        Some((_, package)) if engine_goes => format!(
            "Docker Buildx {buildx} from the {package} package is too old: {needs}. Removing Docker above removes it too."
        ),
        Some((system, package)) => format!(
            "Docker Buildx {buildx} from the {package} package is too old: {needs}. Replace it with Docker's docker-buildx-plugin ({} && {}) and run this again.",
            remove_command(system, std::slice::from_ref(&package)),
            install_command(system, "docker-buildx-plugin"),
        ),
        None => format!(
            "Docker Buildx {buildx} is too old: {needs}. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one."
        ),
    }
}

fn distro_buildx(origin: &DockerOrigin) -> Option<(PackageSystem, String)> {
    let DockerOrigin::Package { system, distro, .. } = origin else {
        return None;
    };
    let names = match system {
        PackageSystem::Deb => &DISTRO_BUILDX_DEB[..],
        PackageSystem::Rpm => &DISTRO_BUILDX_RPM[..],
    };
    distro
        .iter()
        .find(|package| names.contains(&package.as_str()))
        .map(|package| (*system, package.clone()))
}

fn remove_command(system: PackageSystem, packages: &[String]) -> String {
    let manager = match system {
        PackageSystem::Deb => "apt-get",
        PackageSystem::Rpm => "dnf",
    };
    format!("sudo {manager} remove {}", packages.join(" "))
}

fn install_command(system: PackageSystem, package: &str) -> String {
    let manager = match system {
        PackageSystem::Deb => "apt-get",
        PackageSystem::Rpm => "dnf",
    };
    format!("sudo {manager} install {package}")
}

/// The smallest change `--replace-docker` makes that clears every blocker in `blockers` Docker
/// raised, or `None` when there are none or one it can't clear: a Docker it can't tell came from a
/// package manager, or a Docker that doesn't answer.
#[must_use]
pub fn docker_fix(docker: &DockerFacts, blockers: &[Blocker]) -> Option<Vec<DockerStep>> {
    let DockerFacts::Present {
        origin:
            Some(DockerOrigin::Package {
                system,
                distro,
                takes,
            }),
        ..
    } = docker
    else {
        return None;
    };
    if blockers.is_empty()
        || blockers
            .iter()
            .any(|blocker| !REPLACEABLE.contains(&blocker.code))
    {
        return None;
    }
    let raised = |code| blockers.iter().any(|blocker| blocker.code == code);
    if raised(BlockerCode::DockerTooOld)
        || (raised(BlockerCode::BuildxTooOld) && has_distro_engine(distro))
    {
        return Some(vec![DockerStep::Replace {
            remove: distro.clone(),
            takes: takes.clone(),
        }]);
    }
    let mut steps = Vec::new();
    if raised(BlockerCode::BuildxTooOld) {
        let names = match system {
            PackageSystem::Deb => &DISTRO_BUILDX_DEB[..],
            PackageSystem::Rpm => &DISTRO_BUILDX_RPM[..],
        };
        steps.push(DockerStep::SwapBuildx {
            remove: distro
                .iter()
                .filter(|package| names.contains(&package.as_str()))
                .cloned()
                .collect(),
        });
    }
    if raised(BlockerCode::DockerContainerdStoreOff) {
        steps.push(DockerStep::TurnOnImageStore);
    }
    Some(steps)
}

/// `blockers` as one refusal: the only one as it is, or several numbered.
#[must_use]
pub fn listing(blockers: &[Blocker]) -> String {
    match blockers {
        [only] => only.message.clone(),
        many => many
            .iter()
            .enumerate()
            .map(|(index, blocker)| format!("{}. {}", index + 1, blocker.message))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The installer's refusal of a Docker it can't use: every blocker, then `--replace-docker` when
/// it fixes them all.
#[must_use]
pub fn docker_refusal(blockers: &[Blocker], fixable: bool) -> String {
    let mut refusal = match blockers {
        [_] => listing(blockers),
        many => format!(
            "Docker has {} problems Ployz can't work with:\n{}",
            many.len(),
            listing(many)
        ),
    };
    if fixable {
        refusal.push_str("\nAdd --replace-docker to fix this with Docker's own packages.");
    }
    refusal
}

fn zfs_eligibility(facts: &HostFacts) -> ZfsEligibility {
    let route = match choose(
        &facts.os,
        || Ok::<_, Infallible>(facts.secure_boot),
        || Ok(facts.virt.clone()),
    ) {
        Ok(route) => route,
        Err(RouteStop::Blocked(reason)) => return ZfsEligibility::Ineligible { reason },
        Err(RouteStop::Unread(never)) => match never {},
    };
    if let Some(reason) = root_room_blocker(facts.root_filesystem, PoolPlace::Device) {
        return ZfsEligibility::Ineligible { reason };
    }
    let main_disk = root_room_blocker(facts.root_filesystem, PoolPlace::RootFile);
    let mut targets = Vec::new();
    if main_disk.is_none() {
        targets.push(ZfsTarget::MainDisk);
    }
    targets.extend(
        facts
            .disks
            .iter()
            .flatten()
            .filter(|disk| matches!(disk.role, DiskRole::Empty))
            .filter_map(|disk| disk.by_id.clone())
            .map(|by_id| ZfsTarget::Disk { by_id }),
    );
    if let (Some(reason), true) = (main_disk, targets.is_empty()) {
        return ZfsEligibility::Ineligible { reason };
    }
    ZfsEligibility::Eligible {
        targets,
        prepare_minutes: route.prepare_minutes(),
    }
}

/// Where the Machine Pool lives, which decides what ZFS needs of the host root.
#[derive(Clone, Copy)]
pub enum PoolPlace {
    /// A file on the host root that grows into it, so the root keeps its reserve.
    RootFile,
    /// A disk of its own: the root holds only ZFS's test Pool.
    Device,
}

/// Why the host root has too little free space for ZFS with its Pool in `place`.
#[must_use]
pub fn root_room_blocker(root: Filesystem, place: PoolPlace) -> Option<Blocker> {
    let available = root.available_bytes;
    let message = match place {
        PoolPlace::RootFile => {
            let reserve = ployz_core::storage_host_reserve(root.size_bytes);
            if available >= reserve.saturating_add(ZFS_SMOKE_BYTES) {
                return None;
            }
            format!(
                "The disk has {} free, and managed volumes need {}, as Ployz keeps {} of it for the system. Free some space, use a bigger disk, or add `--storage none` to start without managed volumes.",
                gib(available),
                gib(reserve.saturating_add(ZFS_SMOKE_BYTES)),
                gib(reserve)
            )
        }
        PoolPlace::Device => {
            if available >= ZFS_SMOKE_BYTES {
                return None;
            }
            format!(
                "The disk has {} free, and testing ZFS needs {} MiB. Free some space and run this again, or add `--storage none` to start without managed volumes.",
                gib(available),
                ZFS_SMOKE_BYTES / (1024 * 1024)
            )
        }
    };
    Some(Blocker::new(BlockerCode::RootReserve, message))
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

#[cfg(test)]
#[path = "assess_tests.rs"]
mod tests;
