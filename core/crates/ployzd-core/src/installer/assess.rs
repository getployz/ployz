use std::{
    convert::Infallible,
    fs, io,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::Command,
};

use ployz_build::{MINIMUM_BUILDX, MINIMUM_DOCKER_API, MINIMUM_DOCKER_RELEASE};
use ployz_core::probe_document::{
    Assessment, Blocker, BlockerCode, CgroupVersion, Disk, DiskRole, DockerFacts, Filesystem,
    HostFacts, ProbeDocument, Virtualization, ZfsEligibility, ZfsTarget,
};
use serde_json::Value;

use super::os_release;
use super::zfs_route::{RouteStop, choose};
use super::{Error, InstallPaths, command_exists, run_command, run_host, systemctl};

const GIB: u64 = 1024 * 1024 * 1024;
/// Below AWS's and most providers' 8 GB root disks, which hold 7.45 GiB.
const MINIMUM_DISK_BYTES: u64 = 7 * GIB;
pub(super) const ZFS_SMOKE_BYTES: u64 = 128 * 1024 * 1024;
const DOCKER_STAGE: &str = "checking Docker";
const ROOT_STAGE: &str = "inspect host-root capacity for ZFS storage preparation";
const DISKS_STAGE: &str = "list disks";

/// What the host answered to a question about itself, or why it didn't. A caller that goes on
/// without an answer says so where it asks: [`Fact::or_report`] names the cause and the fallback,
/// and a caller that stops matches `Unknown` and refuses.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fact<T> {
    Known(T),
    Unknown(String),
}

impl<T> From<Result<T, String>> for Fact<T> {
    fn from(result: Result<T, String>) -> Self {
        result.map_or_else(Self::Unknown, Self::Known)
    }
}

impl<T> Fact<T> {
    pub(super) fn map<U>(self, change: impl FnOnce(T) -> U) -> Fact<U> {
        match self {
            Self::Known(answer) => Fact::Known(change(answer)),
            Self::Unknown(cause) => Fact::Unknown(cause),
        }
    }

    /// The answer, or `fallback` after printing that `what` couldn't be asked and why.
    pub(super) fn or_report(self, what: &str, fallback: T) -> T {
        match self {
            Self::Known(answer) => answer,
            Self::Unknown(cause) => {
                eprintln!("Couldn't {what}: {cause}");
                fallback
            }
        }
    }
}

pub(super) fn read_root_filesystem() -> Result<Filesystem, Error> {
    let (size_bytes, available_bytes) = crate::host_capacity::filesystem_space(Path::new("/"))
        .map_err(|source| Error::Io {
            stage: ROOT_STAGE,
            source,
        })?;
    Ok(Filesystem {
        size_bytes,
        available_bytes,
    })
}

/// The document `ployzd install --probe --json` prints and the check-in reads.
pub(super) fn probe_json(document: &ProbeDocument) -> Result<String, Error> {
    document.to_json().map_err(|error| Error::Io {
        stage: "print host probe",
        source: io::Error::other(error),
    })
}

pub(super) fn read_facts(paths: &InstallPaths) -> Result<HostFacts, Error> {
    let os = os_release::read(&paths.os_release)?;
    let uts = nix::sys::utsname::uname().map_err(|errno| Error::Io {
        stage: "read kernel and architecture",
        source: io::Error::from(errno),
    })?;
    let root_filesystem = read_root_filesystem()?;
    let mut unread = Vec::new();
    let mut keep = |error: Option<Error>| unread.extend(error.as_ref().map(error_text));
    let (virt, error) = read_virtualization(&paths.proc_dir);
    keep(error);
    // Install reads only this variable, so the probe agrees with it rather than asking mokutil.
    let secure_boot = match read_secure_boot_variable(&paths.secure_boot) {
        Ok(enabled) => Some(enabled),
        Err(error) => {
            keep(Some(error));
            None
        }
    };
    let cgroup = keep_ok(&mut keep, read_cgroup(&paths.proc_dir));
    let cpu_count = keep_ok(&mut keep, read_cpu_count(&paths.proc_dir));
    let memory_total_bytes = keep_ok(&mut keep, read_memory_total(&paths.proc_dir));
    let (disks, errors) = read_disks(root_filesystem);
    for error in errors {
        keep(Some(error));
    }
    // The Docker error lives in `docker.error` and becomes a blocker there.
    let docker = match docker_behind_its_socket() {
        Some(reason) => {
            keep(Some(unreadable("read Docker version", reason)));
            DockerFacts::SocketActivated
        }
        None => read_docker().0,
    };
    let (zpool_present, error) = read_zpool_present(&paths.zfs_module);
    keep(error);
    Ok(HostFacts {
        os,
        kernel: uts.release().to_string_lossy().into_owned(),
        arch: uts.machine().to_string_lossy().into_owned(),
        virt,
        secure_boot,
        cgroup,
        systemd: Path::new("/run/systemd/system").is_dir(),
        cpu_count,
        memory_total_bytes,
        root_filesystem,
        disks,
        docker,
        zpool_present,
        unread,
    })
}

/// An error with every cause, as `main` prints the installer's refusals.
fn error_text(error: &Error) -> String {
    ployz_core::error_chain::inline(error)
}

/// A failure to start `program` named after it, rather than run_command's shared stage.
fn naming_program(error: Error, stage: &'static str) -> Error {
    if let Error::Spawn { source } = error {
        return Error::Io { stage, source };
    }
    error
}

fn keep_ok<T>(keep: &mut impl FnMut(Option<Error>), result: Result<T, Error>) -> Option<T> {
    result.map_err(|error| keep(Some(error))).ok()
}

/// Why the probe doesn't ask Docker, when `docker.socket` listens and `docker.service` isn't
/// running or is still starting. A `docker` command would start the daemon and every container
/// set to restart with it. Install starts it that way, and only that start shows whether a service
/// that failed before fails again.
fn docker_behind_its_socket() -> Option<&'static str> {
    let unit_is = |verb, unit| systemctl("check Docker unit", [verb, "--quiet", unit]).is_ok();
    if !command_exists("dockerd")
        || !unit_is("is-active", "docker.socket")
        || unit_is("is-active", "docker.service")
    {
        return None;
    }
    Some(if unit_is("is-failed", "docker.service") {
        "docker.service failed the last time it ran, and install will try to start it through docker.socket"
    } else {
        "docker.socket is listening but docker.service isn't running, and asking Docker would start it"
    })
}

fn unreadable(stage: &str, message: impl Into<String>) -> Error {
    Error::Command {
        stage: stage.into(),
        message: message.into(),
    }
}

fn read_proc(proc_dir: &Path, file: &str, stage: &'static str) -> Result<String, Error> {
    fs::read_to_string(proc_dir.join(file)).map_err(|source| Error::Io { stage, source })
}

fn read_cgroup(proc_dir: &Path) -> Result<CgroupVersion, Error> {
    const STAGE: &str = "read cgroup layout";
    let mounts = read_proc(proc_dir, "self/mounts", STAGE)?;
    cgroup_version(&mounts).ok_or_else(|| unreadable(STAGE, "no cgroup mount at /sys/fs/cgroup"))
}

fn read_cpu_count(proc_dir: &Path) -> Result<u32, Error> {
    const STAGE: &str = "read CPU count";
    let cpuinfo = read_proc(proc_dir, "cpuinfo", STAGE)?;
    let count = cpuinfo
        .lines()
        .filter(|line| line.split(':').next().map(str::trim) == Some("processor"))
        .count();
    u32::try_from(count)
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| unreadable(STAGE, "no processor lines in cpuinfo"))
}

pub(super) fn read_memory_total(proc_dir: &Path) -> Result<u64, Error> {
    const STAGE: &str = "read memory size";
    let meminfo = read_proc(proc_dir, "meminfo", STAGE)?;
    meminfo
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemTotal:")?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .map(|kib| kib.saturating_mul(1024))
        .ok_or_else(|| unreadable(STAGE, "no MemTotal line in meminfo"))
}

/// Whether any pool is imported. `zpool` loads the ZFS module when it isn't loaded, so it runs
/// only once the module is, and an unloaded module means no pool.
pub(super) fn read_zpool_present(module: &Path) -> (Option<bool>, Option<Error>) {
    if !module.is_dir() {
        return (Some(false), None);
    }
    match run_host("list ZFS pools", "zpool", ["list", "-H"]) {
        Ok(output) => (Some(!output.stdout.trim_ascii().is_empty()), None),
        Err(error) => (
            None,
            Some(naming_program(error, "start zpool to list ZFS pools")),
        ),
    }
}

/// Container kinds `systemd-detect-virt` names; anything else it names is a VM.
const CONTAINERS: [&str; 9] = [
    "docker",
    "podman",
    "rkt",
    "systemd-nspawn",
    "lxc-libvirt",
    "proot",
    "pouch",
    "wsl",
    "container-other",
];

/// The virtualization this Machine runs under, and why it, or an LXC container's privilege, is
/// unknown.
pub(super) fn read_virtualization(proc_dir: &Path) -> (Virtualization, Option<Error>) {
    // OpenVZ hosts expose /proc/bc; its containers have only /proc/vz.
    if proc_dir.join("vz").is_dir() && !proc_dir.join("bc").is_dir() {
        return (Virtualization::OpenVz, None);
    }
    // It exits 1 when it prints `none`, so its output is the answer either way.
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let output = match Command::new("systemd-detect-virt").output() {
        Ok(output) => output,
        Err(source) => {
            let stage = "start systemd-detect-virt to detect virtualization";
            return (Virtualization::Unknown, Some(Error::Io { stage, source }));
        }
    };
    let kind = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let virt = match kind.as_str() {
        "" => {
            let message = format!(
                "systemd-detect-virt printed nothing and exited with {}",
                output.status
            );
            let error = unreadable("detect virtualization", message);
            return (Virtualization::Unknown, Some(error));
        }
        "none" => Virtualization::BareMetal,
        "openvz" => Virtualization::OpenVz,
        "lxc" => {
            return match lxc_is_unprivileged(proc_dir) {
                Ok(unprivileged) => (
                    Virtualization::Lxc {
                        privileged: Some(!unprivileged),
                    },
                    None,
                ),
                Err(error) => (Virtualization::Lxc { privileged: None }, Some(error)),
            };
        }
        kind if CONTAINERS.contains(&kind) => Virtualization::Container { kind: kind.into() },
        kind => Virtualization::Vm { kind: kind.into() },
    };
    (virt, None)
}

fn lxc_is_unprivileged(proc_dir: &Path) -> Result<bool, Error> {
    let map = fs::read_to_string(proc_dir.join("self/uid_map")).map_err(|source| Error::Io {
        stage: "inspect LXC user namespace",
        source,
    })?;
    let mut fields = map.split_whitespace();
    Ok(matches!(
        (fields.next(), fields.next()),
        (Some("0"), Some(outside)) if outside != "0"
    ))
}

/// Firmware Secure Boot state from its EFI variable. A Machine without EFI variables boots with
/// it off.
pub(super) fn read_secure_boot_variable(variable: &Path) -> Result<bool, Error> {
    match fs::read(variable) {
        // The variable is 4 attribute bytes followed by one data byte; 1 means on.
        Ok(variable) => Ok(variable.last() == Some(&1)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io {
            stage: "read Secure Boot state",
            source,
        }),
    }
}

pub(super) fn cgroup_version(mounts: &str) -> Option<CgroupVersion> {
    // A later mount over the same target hides the earlier ones.
    let fstype = |target: &str| {
        mounts.lines().rev().find_map(|line| {
            let mut fields = line.split_whitespace().skip(1);
            (fields.next()? == target).then(|| fields.next()).flatten()
        })
    };
    match fstype("/sys/fs/cgroup")? {
        "cgroup2" => Some(CgroupVersion::V2),
        "tmpfs" if fstype("/sys/fs/cgroup/unified") == Some("cgroup2") => {
            Some(CgroupVersion::Hybrid)
        }
        "tmpfs" => Some(CgroupVersion::V1),
        _ => None,
    }
}

/// The disks `lsblk` lists, and why a disk or the whole listing couldn't be read.
fn read_disks(root: Filesystem) -> (Option<Vec<Disk>>, Vec<Error>) {
    // util-linux before 2.37 has only MOUNTPOINT, one mount per device.
    let mut failure = None;
    let output = ["MOUNTPOINTS", "MOUNTPOINT"]
        .into_iter()
        .find_map(|mounts| {
            #[expect(
                clippy::disallowed_methods,
                reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
            )]
            let mut command = Command::new("lsblk");
            command.args([
                "-J",
                "-b",
                "-o",
                &format!("NAME,PATH,SIZE,TYPE,FSTYPE,PTTYPE,{mounts},PKNAME"),
            ]);
            run_command(DISKS_STAGE, &mut command)
                .map_err(|error| failure = Some(naming_program(error, "start lsblk to list disks")))
                .ok()
        });
    let Some(output) = output else {
        return (None, failure.into_iter().collect());
    };
    let listing: Value = match serde_json::from_slice(&output.stdout) {
        Ok(listing) => listing,
        Err(error) => return (None, vec![unreadable(DISKS_STAGE, error.to_string())]),
    };
    let by_id = disk_ids(Path::new("/dev/disk/by-id"));
    let (disks, errors) = disks_from_lsblk(&listing, root, &by_id);
    (Some(disks), errors)
}

/// The root disk and every empty whole disk, and an error for each such disk whose size didn't
/// parse.
pub(super) fn disks_from_lsblk(
    listing: &Value,
    root: Filesystem,
    by_id: &[(PathBuf, String)],
) -> (Vec<Disk>, Vec<Error>) {
    let devices = listing["blockdevices"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut errors = Vec::new();
    let disks = devices
        .iter()
        .filter(|device| device["type"] == "disk")
        .filter_map(|device| {
            let path = device["path"].as_str()?;
            let role = if mounts_root(device) {
                DiskRole::Root {
                    available: root.available_bytes,
                }
            } else if device["fstype"].is_null()
                && device["pttype"].is_null()
                && device["children"].as_array().is_none_or(Vec::is_empty)
                && mounts(device).all(Value::is_null)
            {
                DiskRole::Empty
            } else {
                return None;
            };
            let size_bytes = match &device["size"] {
                Value::String(size) => size.parse().ok(),
                Value::Number(size) => size.as_u64(),
                Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
            };
            let Some(size_bytes) = size_bytes else {
                errors.push(unreadable(
                    DISKS_STAGE,
                    format!("{path} has size {}", device["size"]),
                ));
                return None;
            };
            Some(Disk {
                path: path.to_owned(),
                by_id: by_id
                    .iter()
                    .find(|(target, _)| target == Path::new(path))
                    .map(|(_, name)| name.clone()),
                size_bytes,
                role,
            })
        })
        .collect();
    (disks, errors)
}

pub(super) fn empty_device(device: &Path) -> Result<PathBuf, Error> {
    let path = fs::canonicalize(device).map_err(|source| Error::Io {
        stage: "resolve ZFS device",
        source,
    })?;
    let metadata = fs::metadata(&path).map_err(|source| Error::Io {
        stage: "inspect ZFS device",
        source,
    })?;
    if !metadata.file_type().is_block_device() {
        return Err(super::refuse(
            "assess ZFS device",
            format!("{} is not a block device", device.display()),
        ));
    }
    let (disks, errors) = read_disks(read_root_filesystem()?);
    if let Some(error) = errors.into_iter().next() {
        return Err(error);
    }
    if let Some(reason) = device_blocker(disks.as_deref().unwrap_or_default(), &path) {
        return Err(super::refuse("assess ZFS device", reason.message));
    }
    Ok(path)
}

fn device_blocker(disks: &[Disk], device: &Path) -> Option<Blocker> {
    (!disks.iter().any(|disk| Path::new(&disk.path) == device && matches!(disk.role, DiskRole::Empty)))
        .then(|| Blocker::new(BlockerCode::DeviceNotEmpty, format!("{} is not an empty whole disk; partitions, filesystems and mounted disks cannot be used", device.display())))
}

/// `mountpoints` from util-linux 2.37 on, `mountpoint` before it.
fn mounts(device: &Value) -> impl Iterator<Item = &Value> {
    match device["mountpoints"].as_array() {
        Some(mounts) => mounts.iter(),
        None => std::slice::from_ref(&device["mountpoint"]).iter(),
    }
}

fn mounts_root(device: &Value) -> bool {
    mounts(device).any(|mount| mount == "/")
        || device["children"]
            .as_array()
            .is_some_and(|children| children.iter().any(mounts_root))
}

fn disk_ids(directory: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut ids: Vec<(PathBuf, String)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
        .filter_map(|entry| {
            let target = fs::canonicalize(entry.path()).ok()?;
            fs::metadata(&target)
                .is_ok_and(|metadata| metadata.file_type().is_block_device())
                .then(|| (target, entry.file_name().to_string_lossy().into_owned()))
        })
        .collect();
    ids.sort_by_key(|(_, name)| (is_hex_serial_id(name), name.clone()));
    ids
}

fn is_hex_serial_id(name: &str) -> bool {
    name.starts_with("wwn-") || name.starts_with("nvme-eui.")
}

/// Docker's facts, and the failed command that stopped reading them.
pub(super) fn read_docker() -> (DockerFacts, Option<Error>) {
    if !command_exists("dockerd") {
        return (DockerFacts::Absent, None);
    }
    // The CLI can't read the server's version only when it can't reach the daemon.
    let Ok(output) = docker_output([
        "version",
        "--format",
        "{{.Server.Version}} {{.Server.APIVersion}}",
    ]) else {
        return (DockerFacts::Stopped, None);
    };
    let (version, api) = output.split_once(' ').unwrap_or((&output, ""));
    let present =
        |buildx, containerd_store, live_restore, error: Option<&Error>| DockerFacts::Present {
            version: version.to_owned(),
            api: api.to_owned(),
            buildx,
            containerd_store,
            live_restore,
            error: error.map(error_text),
        };
    if !at_least(api, MINIMUM_DOCKER_API) {
        return (present(None, None, None, None), None);
    }
    // e.g. `github.com/docker/buildx v0.37.1 c8d4ec2`
    let output = match docker_output(["buildx", "version"]) {
        Ok(output) => output,
        Err(error) => return (present(None, None, None, Some(&error)), Some(error)),
    };
    let buildx = output
        .split_whitespace()
        .nth(1)
        .unwrap_or(&output)
        .to_owned();
    if !at_least(buildx.trim_start_matches('v'), MINIMUM_BUILDX) {
        return (present(Some(buildx), None, None, None), None);
    }
    // e.g. `true [[driver-type io.containerd.snapshotter.v1]]`
    match docker_output(["info", "-f", "{{.LiveRestoreEnabled}} {{.DriverStatus}}"]) {
        Ok(output) => {
            let (live_restore, status) = output.split_once(' ').unwrap_or((&output, ""));
            let containerd_store = status.contains("io.containerd.snapshotter.v1");
            let live_restore = live_restore.parse().ok();
            (
                present(Some(buildx), Some(containerd_store), live_restore, None),
                None,
            )
        }
        Err(error) => (present(Some(buildx), None, None, Some(&error)), Some(error)),
    }
}

fn docker_output<const N: usize>(args: [&str; N]) -> Result<String, Error> {
    let output = run_host(DOCKER_STAGE, "docker", args)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub(super) fn at_least(version: &str, minimum: (u32, u32)) -> bool {
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= minimum,
        _ => false,
    }
}

pub(super) fn assess(facts: &HostFacts) -> Assessment {
    let mut blockers = Vec::new();
    blockers.extend(docker_blocker(&facts.docker));
    if !facts.systemd {
        blockers.push(Blocker::new(
            BlockerCode::NoSystemd,
            Error::SystemdRequired.to_string(),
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
    }
}

fn disk_blocker(disks: &[Disk]) -> Option<Blocker> {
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

/// Refuses a root disk under the floor before host preparation changes anything. A disk
/// listing that fails refuses nothing, as the probe's doesn't.
pub(super) fn verify_disk() -> Result<(), Error> {
    let (disks, errors) = read_disks(read_root_filesystem()?);
    for error in errors {
        eprintln!("Couldn't check the disk size: {}", error_text(&error));
    }
    match disk_blocker(disks.as_deref().unwrap_or_default()) {
        Some(blocker) => Err(super::refuse("check the disk", blocker.message)),
        None => Ok(()),
    }
}

pub(super) fn docker_blocker(docker: &DockerFacts) -> Option<Blocker> {
    let DockerFacts::Present {
        version,
        api,
        buildx,
        containerd_store,
        error,
        ..
    } = docker
    else {
        // Install starts a socket-activated Docker with its first command.
        return matches!(docker, DockerFacts::Stopped).then(|| {
            Blocker::new(
                BlockerCode::DockerStopped,
                "Docker is installed but not running. Start it (systemctl start docker) and run this again.",
            )
        });
    };
    if !at_least(api, MINIMUM_DOCKER_API) {
        return Some(Blocker::new(
            BlockerCode::DockerTooOld,
            format!(
                "Docker {version} is too old: Ployz needs Docker {MINIMUM_DOCKER_RELEASE} or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one."
            ),
        ));
    }
    if let Some(error) = error {
        return Some(Blocker::new(BlockerCode::DockerUnreadable, error.clone()));
    }
    if let Some(buildx) = buildx.as_deref()
        && !at_least(buildx.trim_start_matches('v'), MINIMUM_BUILDX)
    {
        let (major, minor) = MINIMUM_BUILDX;
        return Some(Blocker::new(
            BlockerCode::BuildxTooOld,
            format!(
                "Docker Buildx {buildx} is too old: Ployz needs Buildx {major}.{minor} or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one."
            ),
        ));
    }
    (*containerd_store == Some(false)).then(|| {
        Blocker::new(
            BlockerCode::DockerContainerdStoreOff,
            r#"Docker isn't using the containerd image store, which Ployz needs to build and move images between Servers. Enable it in /etc/docker/daemon.json ("features": {"containerd-snapshotter": true}) and restart Docker, or uninstall Docker and run this again."#,
        )
    })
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
pub(super) enum PoolPlace {
    /// A file on the host root that grows into it, so the root keeps its reserve.
    RootFile,
    /// A disk of its own: the root holds only ZFS's test Pool.
    Device,
}

/// Why the host root has too little free space for ZFS with its Pool in `place`.
pub(super) fn root_room_blocker(root: Filesystem, place: PoolPlace) -> Option<Blocker> {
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
