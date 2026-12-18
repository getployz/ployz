//! Reading the host: each fact, and why one couldn't be read.

use std::{
    fs, io,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::Command,
};

use ployz_core::probe_document::{
    CgroupVersion, Disk, DiskRole, DockerFacts, Filesystem, HostFacts, Virtualization,
};
use serde_json::Value;

use super::command::{error_text, naming_program, run_command, run_host, unreadable};
use super::docker::{self, read_docker};
use super::{Error, os_release};

const ROOT_STAGE: &str = "inspect host-root capacity for ZFS storage preparation";
const DISKS_STAGE: &str = "list disks";

/// Where the host's facts are read from: the system's own paths, or a test's.
#[derive(Clone, Debug)]
pub struct HostPaths {
    pub os_release: PathBuf,
    pub secure_boot: PathBuf,
    pub proc_dir: PathBuf,
    /// Present only while the ZFS kernel module is loaded.
    pub zfs_module: PathBuf,
}

impl HostPaths {
    #[must_use]
    pub fn system() -> Self {
        Self {
            os_release: PathBuf::from("/etc/os-release"),
            secure_boot: PathBuf::from(
                "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c",
            ),
            proc_dir: PathBuf::from("/proc"),
            zfs_module: PathBuf::from("/sys/module/zfs"),
        }
    }

    #[cfg(test)]
    pub(crate) fn at(root: &Path) -> Self {
        Self {
            os_release: root.join("os-release"),
            secure_boot: root.join("efivars/SecureBoot"),
            proc_dir: root.join("proc"),
            zfs_module: root.join("sys/module/zfs"),
        }
    }
}

/// The size and free space of the filesystem holding `path`, in bytes.
///
/// # Errors
///
/// Fails when `statvfs` does.
pub fn filesystem_space(path: impl AsRef<Path>) -> io::Result<(u64, u64)> {
    let stat = nix::sys::statvfs::statvfs(path.as_ref()).map_err(io::Error::other)?;
    Ok((
        stat.blocks().saturating_mul(stat.fragment_size()),
        stat.blocks_available().saturating_mul(stat.fragment_size()),
    ))
}

pub fn read_root_filesystem() -> Result<Filesystem, Error> {
    let (size_bytes, available_bytes) =
        filesystem_space(Path::new("/")).map_err(|source| Error::Io {
            stage: ROOT_STAGE,
            source,
        })?;
    Ok(Filesystem {
        size_bytes,
        available_bytes,
    })
}

pub fn read_facts(paths: &HostPaths) -> Result<HostFacts, Error> {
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
    let docker = match docker::behind_its_socket() {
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

fn keep_ok<T>(keep: &mut impl FnMut(Option<Error>), result: Result<T, Error>) -> Option<T> {
    result.map_err(|error| keep(Some(error))).ok()
}

fn read_proc(proc_dir: &Path, file: &str, stage: &'static str) -> Result<String, Error> {
    fs::read_to_string(proc_dir.join(file)).map_err(|source| Error::Io { stage, source })
}

pub(crate) fn read_cgroup(proc_dir: &Path) -> Result<CgroupVersion, Error> {
    const STAGE: &str = "read cgroup layout";
    let mounts = read_proc(proc_dir, "self/mounts", STAGE)?;
    cgroup_version(&mounts).ok_or_else(|| unreadable(STAGE, "no cgroup mount at /sys/fs/cgroup"))
}

pub(crate) fn read_cpu_count(proc_dir: &Path) -> Result<u32, Error> {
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

pub fn read_memory_total(proc_dir: &Path) -> Result<u64, Error> {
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
#[must_use]
pub fn read_zpool_present(module: &Path) -> (Option<bool>, Option<Error>) {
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
#[must_use]
pub fn read_virtualization(proc_dir: &Path) -> (Virtualization, Option<Error>) {
    // OpenVZ hosts expose /proc/bc; its containers have only /proc/vz.
    if proc_dir.join("vz").is_dir() && !proc_dir.join("bc").is_dir() {
        return (Virtualization::OpenVz, None);
    }
    // It exits 1 when it prints `none`, so its output is the answer either way.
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
pub fn read_secure_boot_variable(variable: &Path) -> Result<bool, Error> {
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

pub(crate) fn cgroup_version(mounts: &str) -> Option<CgroupVersion> {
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
#[must_use]
pub fn read_disks(root: Filesystem) -> (Option<Vec<Disk>>, Vec<Error>) {
    // util-linux before 2.37 has only MOUNTPOINT, one mount per device.
    let mut failure = None;
    let output = ["MOUNTPOINTS", "MOUNTPOINT"]
        .into_iter()
        .find_map(|mounts| {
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
pub(crate) fn disks_from_lsblk(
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
