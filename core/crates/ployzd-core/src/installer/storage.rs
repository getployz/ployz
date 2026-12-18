//! Optional ZFS preparation for a fresh Machine.

use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

use crate::machine_pool::{DEVICE_BACKED_POOL_NAME, DeviceMarker};
use ployz_core::StoragePreparation;
use ployz_core::probe_document::{OsRelease, Virtualization};

use super::assess::{
    PoolPlace, ZFS_SMOKE_BYTES, read_root_filesystem, read_secure_boot_variable,
    read_virtualization, root_room_blocker,
};
use super::packages::PackageManager;
use super::packages::RouteManager;
use super::{
    Error, InstallPaths, command_exists, finished, refuse, run_apt, run_command, run_host,
};
use super::{
    host::write_file_atomically,
    release::{staging_directory, verify_checksum, write_private},
};
use ployz_host::{RouteStop, ZfsRoute, choose};

const POSIX_STAT_BLOCK_BYTES: u64 = 512;

pub(super) fn prepare_storage(
    storage: &StoragePreparation,
    paths: &InstallPaths,
) -> Result<(), Error> {
    match storage {
        StoragePreparation::None => Ok(()),
        StoragePreparation::Zfs { device: None } => {
            prepare_zfs(paths, PoolPlace::RootFile)?;
            reconcile_device_pool_marker(paths)?;
            println!("ZFS storage preparation validated; no Machine Pool was created");
            Ok(())
        }
        StoragePreparation::Zfs {
            device: Some(device),
        } => {
            let device = device.as_path();
            fs::canonicalize(device).map_err(|source| Error::Io {
                stage: "resolve ZFS device",
                source,
            })?;
            if paths.device_pool.backing().exists() {
                return Err(refuse(
                    STAGE,
                    "a file-backed Machine Pool already exists; refusing to replace it with a device Pool",
                ));
            }
            let module_loaded = paths.zfs_module.is_dir()
                || (command_exists("zpool")
                    && run_host("load ZFS kernel module for retry", "modprobe", ["zfs"]).is_ok());
            if module_loaded && existing_device_pool(device, &paths.sys_class_block)? {
                return remember_device_pool(paths);
            }
            super::assess::empty_device(device)?;
            prepare_zfs(paths, PoolPlace::Device)?;
            if !existing_device_pool(device, &paths.sys_class_block)? {
                let assessed = super::assess::empty_device(device)?;
                create_device_pool(device, &assessed, paths)?;
            } else {
                remember_device_pool(paths)?;
            }
            println!(
                "Machine Pool {DEVICE_BACKED_POOL_NAME} is ready on {}",
                device.display()
            );
            Ok(())
        }
    }
}

fn remember_device_pool(paths: &InstallPaths) -> Result<(), Error> {
    paths.device_pool.confirm().map_err(|source| Error::Io {
        stage: "remember device Machine Pool",
        source,
    })
}

fn create_device_pool(device: &Path, assessed: &Path, paths: &InstallPaths) -> Result<(), Error> {
    let resolved = fs::canonicalize(device).map_err(|source| Error::Io {
        stage: "resolve ZFS device before creation",
        source,
    })?;
    if resolved != assessed {
        return Err(refuse(
            STAGE,
            "the selected device path changed during assessment",
        ));
    }
    zpool_stdout([
        OsStr::new("create"),
        OsStr::new("-m"),
        OsStr::new("none"),
        OsStr::new("-o"),
        OsStr::new("ashift=12"),
        OsStr::new("-o"),
        OsStr::new(crate::machine_pool::LINE_COMMENT_OPTION),
        OsStr::new("-O"),
        OsStr::new("canmount=off"),
        OsStr::new(DEVICE_BACKED_POOL_NAME),
        device.as_os_str(),
    ])?;
    if !existing_device_pool(device, &paths.sys_class_block)? {
        return Err(refuse(
            STAGE,
            "the device Machine Pool was not imported after creation",
        ));
    }
    remember_device_pool(paths)
}

fn zpool_stdout(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "/usr/bin/timeout --signal=KILL 30s bounds each zpool call"
    )]
    let mut command = Command::new("/usr/bin/timeout");
    command.args(["--signal=KILL", "30s", "zpool"]).args(args);
    let output = run_command(STAGE, &mut command)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn reconcile_device_pool_marker(paths: &InstallPaths) -> Result<(), Error> {
    if !paths.device_pool.marker().exists() {
        return Ok(());
    }
    let imported = zpool_stdout(["list", "-H", "-o", "name"])?;
    let exported = zpool_stdout(["import"])?;
    let exported = crate::machine_pool::importable_names(&exported)
        .map_err(|error| refuse(STAGE, error.to_string()))?;
    if imported.lines().any(|name| name == DEVICE_BACKED_POOL_NAME)
        || exported.contains(&DEVICE_BACKED_POOL_NAME)
    {
        return Ok(());
    }
    let marker = paths.device_pool.read().map_err(|source| Error::Io {
        stage: "read device Machine Pool ownership",
        source,
    })?;
    let backing = paths.device_pool.backing();
    if marker == DeviceMarker::Unconfirmed && backing.exists() {
        let labels = zpool_stdout([OsStr::new("import"), OsStr::new("-d"), backing.as_os_str()])?;
        let labels = crate::machine_pool::importable_names(&labels)
            .map_err(|error| refuse(STAGE, error.to_string()))?;
        if labels.as_slice() == [crate::machine_pool::ROOT_BACKED_POOL_NAME]
            || imported
                .lines()
                .any(|name| name == crate::machine_pool::ROOT_BACKED_POOL_NAME)
        {
            return paths.device_pool.discard().map_err(|source| Error::Io {
                stage: "remove stale device Machine Pool marker",
                source,
            });
        }
    }
    Err(refuse(
        STAGE,
        "device Machine Pool is unavailable; refusing to discard confirmed or unresolved ownership",
    ))
}

fn existing_device_pool(device: &Path, sys_block: &Path) -> Result<bool, Error> {
    if !command_exists("zpool") {
        return Ok(false);
    }
    let pools = zpool_stdout(crate::machine_pool::ZPOOL_LIST)?;
    let pool = crate::machine_pool::one_usable(&pools)
        .map_err(|error| refuse(STAGE, error.to_string()))?;
    let device = fs::canonicalize(device).map_err(|source| Error::Io {
        stage: "resolve ZFS device",
        source,
    })?;
    if let Some(pool) = pool {
        if pool.name() != DEVICE_BACKED_POOL_NAME {
            return Err(refuse(
                STAGE,
                format!(
                    "named-device storage requires a single Machine Pool; found {}",
                    pool.name()
                ),
            ));
        }
        let comment = zpool_stdout([
            "get",
            "-H",
            "-o",
            "value",
            "comment",
            DEVICE_BACKED_POOL_NAME,
        ])?;
        if comment.trim() != crate::machine_pool::LINE_COMMENT {
            return Err(earlier_line());
        }
    } else {
        let scan = zpool_stdout(["import"])?;
        let names = crate::machine_pool::importable_names(&scan)
            .map_err(|error| refuse(STAGE, error.to_string()))?;
        let count = names
            .iter()
            .filter(|name| **name == DEVICE_BACKED_POOL_NAME)
            .count();
        if count > 1 {
            return Err(refuse(
                STAGE,
                "ambiguous device Machine Pool labels; refusing to choose one",
            ));
        }
        if count == 0 {
            return Ok(false);
        }
        let status = scan
            .split("pool:")
            .skip(1)
            .find(|section| section.split_whitespace().next() == Some(DEVICE_BACKED_POOL_NAME))
            .ok_or_else(|| refuse(STAGE, "device Machine Pool label is incomplete"))?;
        require_device_backing(status, &device, sys_block)?;
        if !crate::machine_pool::scanned_on_this_line(&scan, DEVICE_BACKED_POOL_NAME) {
            return Err(earlier_line());
        }
        zpool_stdout(["import", "-N", DEVICE_BACKED_POOL_NAME])?;
    }
    let status = zpool_stdout(["status", "-LP", DEVICE_BACKED_POOL_NAME])?;
    require_device_backing(&status, &device, sys_block)?;
    let pools = zpool_stdout(crate::machine_pool::ZPOOL_LIST)?;
    match crate::machine_pool::one_usable(&pools)
        .map_err(|error| refuse(STAGE, error.to_string()))?
    {
        Some(pool) if pool.name() == DEVICE_BACKED_POOL_NAME => Ok(true),
        _ => Err(refuse(
            STAGE,
            "the device Machine Pool is not the sole usable imported Pool",
        )),
    }
}

/// Why the installer leaves a device Pool without this line's comment where it is.
fn earlier_line() -> Error {
    refuse(
        STAGE,
        format!(
            "Machine Pool {DEVICE_BACKED_POOL_NAME} wasn't created by Ployz 1.x and may hold an earlier Ployz's data; refusing to use it"
        ),
    )
}

fn require_device_backing(status: &str, device: &Path, sys_block: &Path) -> Result<(), Error> {
    if !device_pool_matches(status, device, sys_block) {
        return Err(refuse(
            STAGE,
            format!(
                "Machine Pool {DEVICE_BACKED_POOL_NAME} is not backed solely by {}",
                device.display()
            ),
        ));
    }
    Ok(())
}

fn device_pool_matches(status: &str, device: &Path, sys_block: &Path) -> bool {
    let status = status
        .split_once("config:")
        .map_or(status, |(_, config)| config);
    let mut devices = status.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let name = fields.next()?;
        let state = fields.next()?;
        (name != DEVICE_BACKED_POOL_NAME
            && matches!(
                state,
                "ONLINE" | "DEGRADED" | "OFFLINE" | "UNAVAIL" | "FAULTED" | "REMOVED"
            ))
        .then_some(name)
    });
    devices.next().is_some_and(|name| {
        let backing = if name.starts_with('/') {
            PathBuf::from(name)
        } else {
            Path::new("/dev").join(name)
        };
        let backing = fs::canonicalize(&backing)
            .or_else(|_| fs::canonicalize(Path::new("/dev/disk/by-id").join(name)))
            .or_else(|_| fs::canonicalize(Path::new("/dev/disk/by-path").join(name)))
            .unwrap_or(backing);
        backing == device || partition_of(&backing, device, sys_block)
    }) && devices.next().is_none()
}

fn partition_of(partition: &Path, disk: &Path, sys_block: &Path) -> bool {
    let (Some(partition), Some(disk)) = (partition.file_name(), disk.file_name()) else {
        return false;
    };
    let partition = sys_block.join(partition);
    if !partition.join("partition").exists() {
        return false;
    }
    let (Ok(partition), Ok(disk)) = (
        fs::canonicalize(partition),
        fs::canonicalize(sys_block.join(disk)),
    ) else {
        return false;
    };
    partition.parent() == Some(disk.as_path())
}

pub(super) const STAGE: &str = "prepare ZFS storage";

fn install_route(
    route: ZfsRoute,
    paths: &InstallPaths,
    os: &OsRelease,
    kernel: &str,
) -> Result<(), Error> {
    super::prepare::install_waiting_for_preparation(
        paths,
        route.package_manager(),
        || match route {
            ZfsRoute::Ubuntu => install_zfs_packages(kernel, paths),
            ZfsRoute::Debian { codename, keyring } => prepare_debian_zfs(
                &paths.apt_dir,
                os,
                codename,
                keyring,
                kernel,
                super::prepare::prepared_dkms_build(paths, kernel),
            ),
            ZfsRoute::AmazonLinux => prepare_amazon_zfs(
                &paths.layout.prepare_zfs_dir(),
                &paths.modules_load_dir,
                &paths.staging_dir,
                os,
                kernel,
                OPENZFS_SHA256,
            ),
        },
    )
}

fn prepare_zfs(paths: &InstallPaths, place: PoolPlace) -> Result<(), Error> {
    let (os, route) = zfs_preflight(paths)?;
    let kernel = uname("-r", "read running kernel")?;
    // ZFS this Machine installed or built earlier stays, so a retry skips the package refresh.
    let install = !zfs_installed(&kernel);
    // Before the host-root check, which reads the real disk, so tests can reach this refusal.
    if install && matches!(route, ZfsRoute::AmazonLinux) {
        require_kernel_devel(&os, &kernel)?;
    }
    require_host_root_room(place)?;
    let cap = zfs_arc_max(paths)?;
    if install {
        let started = Instant::now();
        install_route(route, paths, &os, &kernel)?;
        finished("Installed ZFS", started);
    }
    let started = Instant::now();
    // Written only once ZFS is in place, so every refusal above leaves the host untouched.
    persist_zfs_arc_max(paths, cap)?;
    run_host("load ZFS kernel module", "modprobe", ["zfs"])?;
    set_and_verify_zfs_arc_max(paths, cap)?;
    validate_zfs(paths, place)?;
    finished("Loaded ZFS and tested it with a scratch Pool", started);
    Ok(())
}

pub(super) fn zfs_preflight(paths: &InstallPaths) -> Result<(OsRelease, ZfsRoute), Error> {
    let os = ployz_host::os_release::read(&paths.os_release)?;
    let route = choose(
        &os,
        || read_secure_boot_variable(&paths.secure_boot).map(Some),
        || {
            let (virt, unread) = read_virtualization(&paths.proc_dir);
            // Install never refused a Machine whose virtualization it couldn't detect.
            match (&virt, unread) {
                (Virtualization::Lxc { privileged: None }, Some(error)) => Err(error),
                _ => Ok(virt),
            }
        },
    )
    .map_err(|stop| match stop {
        RouteStop::Blocked(reason) => refuse(STAGE, reason.message),
        RouteStop::Unread(error) => error.into(),
    })?;
    let package_manager = route.package_manager().command();
    if !command_exists(package_manager) {
        return Err(refuse(
            STAGE,
            format!(
                "{} {package_manager} is required for ZFS storage preparation",
                os.name
            ),
        ));
    }
    Ok((os, route))
}

/// A build step that failed: its name, as the refusal shows it, and the cause for the log.
pub(super) struct BuildFailure {
    pub(super) step: &'static str,
    pub(super) cause: Error,
}

/// Names `step` as the failure of whatever error it wraps.
fn failed(step: &'static str) -> impl FnOnce(Error) -> BuildFailure {
    move |cause| BuildFailure { step, cause }
}

fn run_step(step: &'static str, command: &mut Command) -> Result<(), BuildFailure> {
    run_command(step, command).map(drop).map_err(failed(step))
}

/// # Errors
///
/// Names the OS, kernel and failing step, and points at `--storage none`.
fn build_zfs_module(
    os: &OsRelease,
    kernel: &str,
    warn_slow_build: bool,
    build: impl FnOnce() -> Result<(), BuildFailure>,
) -> Result<(), Error> {
    if warn_slow_build {
        eprintln!(
            "WARNING: {} doesn't include ZFS, so Ployz is building it for kernel {kernel}. This can take up to 20 minutes on small Servers. Ubuntu includes ZFS and sets up in seconds.",
            os.display()
        );
    }
    build()
        .and_then(|()| {
            if zfs_installed(kernel) {
                Ok(())
            } else {
                Err(failed("the ZFS module check")(Error::Verification(
                    format!("no ZFS module or tools for kernel {kernel}"),
                )))
            }
        })
        .map_err(|BuildFailure { step, cause }| {
            // The drafted message has no room for the cause; keep it in the install log.
            eprintln!("{cause}");
            refuse(STAGE, format!(
                "Couldn't build ZFS for kernel {kernel} on {}: {step} failed. Add `--storage none` to start without managed volumes.",
                os.display()
            ))
        })
}

/// Whether `kernel` has a ZFS module and the userspace tools that drive it.
#[expect(
    clippy::disallowed_methods,
    reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
)]
pub(super) fn zfs_installed(kernel: &str) -> bool {
    command_exists("zpool")
        && command_exists("zfs")
        && Command::new("modinfo")
            .args(["-k", kernel, "zfs"])
            .output()
            .is_ok_and(|output| output.status.success())
}

/// Adds `contrib` in its own source and installs Debian's `zfs-dkms`, whose install builds the
/// module for every kernel with headers. A module preparation already built is installed as it
/// is, beside `zfsutils-linux` alone, since `zfs-dkms` would build it again.
fn prepare_debian_zfs(
    apt_dir: &Path,
    os: &OsRelease,
    codename: &str,
    keyring: &str,
    kernel: &str,
    prepared: Option<super::prepare::PreparedBuild>,
) -> Result<(), Error> {
    build_zfs_module(os, kernel, prepared.is_none(), || {
        let flavour = debian_kernel_flavour_step(kernel)?;
        enable_debian_contrib(apt_dir, codename, keyring)?;
        // The flavour's meta package pulls headers for future kernels, so DKMS can rebuild.
        run_step(
            "installing kernel headers",
            &mut PackageManager::Apt.install([
                format!("linux-headers-{kernel}"),
                format!("linux-headers-{flavour}"),
            ]),
        )?;
        if let Some(build) = prepared {
            let step = "installing the prepared ZFS build";
            super::prepare::install_prepared_build(&build, kernel).map_err(failed(step))?;
            return run_step(
                "installing zfsutils-linux",
                &mut PackageManager::Apt.install(["zfsutils-linux"]),
            );
        }
        // run_apt's noninteractive frontend and closed stdin keep the CDDL debconf note from blocking.
        run_step(
            "installing zfs-dkms",
            &mut PackageManager::Apt.install(["zfs-dkms", "zfsutils-linux"]),
        )?;
        install_packaged_build(kernel, PackageManager::Apt)
    })
}

/// Installs the installed `zfs-dkms`'s own build for `kernel`, which its package manager skips
/// when the package is already installed. The package's build is installed, never claimed.
#[expect(
    clippy::disallowed_methods,
    reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
)]
fn install_packaged_build(
    kernel: &str,
    package_manager: PackageManager,
) -> Result<(), BuildFailure> {
    if zfs_installed(kernel) {
        return Ok(());
    }
    let Some(version) = package_manager.zfs_dkms_version() else {
        return Ok(());
    };
    run_step(
        "installing the zfs-dkms build",
        Command::new("dkms").args(["install", "-m", "zfs", "-v", &version, "-k", kernel]),
    )
}

pub(super) fn debian_contrib_source(apt_dir: &Path) -> PathBuf {
    apt_dir.join("sources.list.d/ployz-contrib.sources")
}

pub(super) fn debian_kernel_flavour_step(kernel: &str) -> Result<&str, BuildFailure> {
    debian_kernel_flavour(kernel).ok_or_else(|| {
        failed("reading the kernel flavour")(Error::Verification(format!(
            "kernel {kernel} names no Debian flavour"
        )))
    })
}

pub(super) fn enable_debian_contrib(
    apt_dir: &Path,
    codename: &str,
    keyring: &str,
) -> Result<(), BuildFailure> {
    write_file_atomically(
        &debian_contrib_source(apt_dir),
        &format!(
            "Types: deb\nURIs: http://deb.debian.org/debian\nSuites: {codename} {codename}-updates\nComponents: contrib\nSigned-By: /usr/share/keyrings/{keyring}\n\nTypes: deb\nURIs: http://security.debian.org/debian-security\nSuites: {codename}-security\nComponents: contrib\nSigned-By: /usr/share/keyrings/{keyring}\n"
        ),
        "turning on contrib",
    )
    .map_err(failed("turning on contrib"))?;
    let step = "apt-get update";
    run_apt(step, ["update", "-qq"], None)
        .map(drop)
        .map_err(failed(step))
}

/// The OpenZFS release Amazon Linux builds. Its kernel range (4.18–7.2) covers AL2023's 6.1
/// and 6.12; bumping it is a deliberate change, checksum and library packages included.
const OPENZFS_VERSION: &str = "2.4.4";
/// SHA-256 of the [`OPENZFS_VERSION`] release tarball, lowercase hex.
pub(super) const OPENZFS_SHA256: &str =
    "2a3c70d55a37cc71618a95a60e81ad66530201eb118d37741dc92efcf848c8b1";
/// The DKMS module, the userspace tools and the libraries they link.
const OPENZFS_PACKAGES: [&str; 6] = [
    "zfs-dkms",
    "zfs",
    "libzfs7",
    "libzpool7",
    "libnvpair3",
    "libuutil3",
];

/// Build dependencies of the OpenZFS RPMs, besides the running kernel's `kernel-devel`.
pub(super) const OPENZFS_BUILD_DEPENDENCIES: [&str; 20] = [
    "dkms",
    "gcc",
    "make",
    "rpm-build",
    "tar",
    "elfutils-libelf-devel",
    "libaio-devel",
    "libattr-devel",
    "libblkid-devel",
    "libffi-devel",
    "libtirpc-devel",
    "libudev-devel",
    "libuuid-devel",
    "ncompress",
    "openssl-devel",
    "python3-cffi",
    "python3-devel",
    "python3-packaging",
    "python3-setuptools",
    "zlib-devel",
];

/// The dnf capability of the headers for `kernel`; AL2023 names its provider kernel-devel or
/// kernel6.12-devel.
pub(super) fn kernel_devel(kernel: &str) -> String {
    format!("kernel-devel-uname-r = {kernel}")
}

/// Refuses when no repository offers `kernel-devel` for the running kernel.
pub(super) fn require_kernel_devel(os: &OsRelease, kernel: &str) -> Result<(), Error> {
    let providers = command_stdout(
        "find kernel-devel for the running kernel",
        "dnf",
        ["-q", "repoquery", "--whatprovides", &kernel_devel(kernel)],
    )?;
    if providers.trim().is_empty() {
        return Err(refuse(
            STAGE,
            format!(
                "{} has no kernel-devel package for the running kernel {kernel}, so ZFS can't be built for it. Update the kernel, reboot, and retry, or add `--storage none`.",
                os.display()
            ),
        ));
    }
    Ok(())
}

fn prepare_amazon_zfs(
    prepared: &Path,
    modules_load_dir: &Path,
    staging: &Path,
    os: &OsRelease,
    kernel: &str,
    tarball_sha256: &str,
) -> Result<(), Error> {
    build_zfs_module(os, kernel, true, || {
        let scratch;
        let rpms = match built_rpms(&prepared.join(format!("zfs-{OPENZFS_VERSION}"))) {
            Ok(rpms) => rpms,
            Err(_) => {
                scratch =
                    staging_directory(staging).map_err(failed("staging the OpenZFS build"))?;
                let tarball = download_openzfs(scratch.path(), tarball_sha256)?;
                run_step(
                    "installing build dependencies",
                    &mut PackageManager::Dnf.install(
                        std::iter::once(kernel_devel(kernel))
                            .chain(OPENZFS_BUILD_DEPENDENCIES.map(str::to_owned)),
                    ),
                )?;
                make_openzfs_rpms(scratch.path(), &tarball)?
            }
        };
        // zfs-dkms's install builds and installs the module for the running kernel.
        run_step(
            "installing the ZFS RPMs",
            &mut PackageManager::Dnf.install(rpms),
        )?;
        install_packaged_build(kernel, PackageManager::Dnf)?;
        // The RPMs enable zfs-import-cache, zfs-mount and zfs.target, but those skip unless the
        // module is loaded, and upstream leaves loading it at boot commented out. Debian's
        // zfs-load-module.service does this there.
        let step = "loading ZFS at boot";
        fs::create_dir_all(modules_load_dir)
            .map_err(|source| Error::Io {
                stage: step,
                source,
            })
            .and_then(|()| {
                write_file_atomically(&modules_load_dir.join("ployz-zfs.conf"), "zfs\n", step)
            })
            .map_err(failed(step))
    })
}

pub(super) fn download_openzfs(dir: &Path, sha256: &str) -> Result<PathBuf, BuildFailure> {
    let version = OPENZFS_VERSION;
    let name = format!("zfs-{version}.tar.gz");
    let tarball = dir.join(&name);
    let cached = fs::read(&tarball)
        .ok()
        .is_some_and(|bytes| verify_checksum(&bytes, &name, sha256).is_ok());
    if cached {
        return Ok(tarball);
    }
    let step = "downloading OpenZFS";
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let mut download = Command::new("curl");
    download
        .args([
            "--proto",
            "=https",
            "--tlsv1.2",
            "-fsSL",
            "--retry",
            "3",
            "-o",
        ])
        .arg(&tarball)
        .arg(format!(
            "https://github.com/openzfs/zfs/releases/download/zfs-{version}/{name}"
        ));
    run_step(step, &mut download)?;
    let bytes = fs::read(&tarball)
        .map_err(|source| Error::Io {
            stage: step,
            source,
        })
        .map_err(failed(step))?;
    // Checked before anything is installed, so a bad download leaves the Machine untouched.
    verify_checksum(&bytes, &name, sha256).map_err(failed("the OpenZFS checksum check"))?;
    Ok(tarball)
}

#[expect(
    clippy::disallowed_methods,
    reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
)]
pub(super) fn make_openzfs_rpms(dir: &Path, tarball: &Path) -> Result<Vec<PathBuf>, BuildFailure> {
    let mut unpack = Command::new("tar");
    unpack
        .args(["--no-same-owner", "-xzf"])
        .arg(tarball)
        .arg("-C")
        .arg(dir);
    run_step("unpacking OpenZFS", &mut unpack)?;
    let source = dir.join(format!("zfs-{OPENZFS_VERSION}"));
    // The RPM specs configure their own builds; this only prepares `make dist`.
    let mut configure = Command::new("./configure");
    configure.arg("--with-config=user").current_dir(&source);
    run_step("configuring OpenZFS", &mut configure)?;
    // AL2023's kernel-devel carries Epoch 1, so zfs-dkms's Fedora-only kernel range pins
    // conflict with every AL2023 kernel. Building it as non-Fedora drops them.
    let step = "building the ZFS RPMs";
    let mut make = Command::new("make");
    make.args(["rpm-utils", "rpm-dkms", "RPM_DEFINE_DKMS=--undefine=fedora"])
        .current_dir(&source);
    run_step(step, &mut make)?;
    built_rpms(&source).map_err(failed(step))
}

/// The binary RPMs of [`OPENZFS_PACKAGES`] that `make` left in `source`.
fn built_rpms(source: &Path) -> Result<Vec<PathBuf>, Error> {
    let files: Vec<PathBuf> = fs::read_dir(source)
        .map_err(|source| Error::Io {
            stage: "find built ZFS RPMs",
            source,
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    OPENZFS_PACKAGES
        .iter()
        .map(|package| {
            let prefix = format!("{package}-{OPENZFS_VERSION}-");
            files
                .iter()
                .find(|path| {
                    path.file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| {
                            name.starts_with(&prefix)
                                && name.ends_with(".rpm")
                                && !name.ends_with(".src.rpm")
                        })
                })
                .cloned()
                .ok_or_else(|| Error::Verification(format!("no {package} RPM was built")))
        })
        .collect()
}

/// The flavour Debian names header packages after: `6.1.0-28-cloud-amd64` → `cloud-amd64`.
fn debian_kernel_flavour(kernel: &str) -> Option<&str> {
    kernel
        .match_indices('-')
        .map(|(index, _)| &kernel[index + 1..])
        .find(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
        .filter(|flavour| !flavour.is_empty())
}

pub(super) fn uname(arg: &str, stage: &str) -> Result<String, Error> {
    let output = run_host(stage, "uname", [arg])?;
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if value.is_empty() {
        Err(Error::Command {
            stage: stage.into(),
            message: "returned no value".into(),
        })
    } else {
        Ok(value)
    }
}

fn require_host_root_room(place: PoolPlace) -> Result<(), Error> {
    match root_room_blocker(read_root_filesystem()?, place) {
        Some(blocker) => Err(refuse(STAGE, blocker.message)),
        None => Ok(()),
    }
}

fn zfs_arc_max(paths: &InstallPaths) -> Result<u64, Error> {
    let total = super::assess::read_memory_total(&paths.proc_dir).map_err(|error| {
        if let ployz_host::Error::Io { source, .. } = error {
            return Error::Io {
                stage: "read total RAM for ZFS ARC limit",
                source,
            };
        }
        refuse(STAGE, "Could not read total RAM for the ZFS ARC limit")
    })?;
    Ok((total / 4).clamp(256 * 1024 * 1024, 1024 * 1024 * 1024))
}

fn persist_zfs_arc_max(paths: &InstallPaths, cap: u64) -> Result<(), Error> {
    fs::create_dir_all(&paths.modprobe_dir).map_err(|source| Error::Io {
        stage: "create ZFS module configuration directory",
        source,
    })?;
    write_file_atomically(
        &paths.modprobe_dir.join("ployz-zfs.conf"),
        &format!("options zfs zfs_arc_max={cap}\n"),
        "persist ZFS ARC limit",
    )
}

fn package_has_zfs_module(files: &str, kernel: &str) -> bool {
    let marker = format!("/lib/modules/{kernel}/");
    files.lines().any(|line| {
        line.contains(&marker) && (line.ends_with("/zfs.ko") || line.contains("/zfs.ko."))
    })
}

fn installed_package_files(candidate: &str) -> Result<Option<String>, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let output = Command::new("dpkg-query")
        .args(["-L", candidate])
        .output()
        .map_err(|source| Error::Io {
            stage: "inspect installed Ubuntu ZFS module package",
            source,
        })?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// Runs `install` with man-db's database rebuild paused, then turns it back on. On a fresh
/// Ubuntu 24.04 Server, indexing zfsutils-linux's manual pages took 8 of the install's 29 seconds;
/// man-db's daily timer indexes them later.
fn without_man_db_update<T>(
    auto_update: &Path,
    install: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let paused = fs::remove_file(auto_update).is_ok();
    let result = install();
    if paused && let Err(error) = fs::write(auto_update, b"") {
        eprintln!(
            "Couldn't turn man-db's database rebuild back on; create {} to: {error}",
            auto_update.display()
        );
    }
    result
}

pub(super) fn install_zfs_packages(kernel: &str, paths: &InstallPaths) -> Result<(), Error> {
    let staging = &paths.staging_dir;
    let started = Instant::now();
    run_apt("refresh Ubuntu packages for ZFS", ["update", "-qq"], None)?;
    finished("Refreshed Ubuntu's package lists", started);
    let mut package = None;
    let mut download_error = None;
    for candidate in [
        format!("linux-main-modules-zfs-{kernel}"),
        format!("linux-modules-zfs-{kernel}"),
        format!("linux-modules-{kernel}"),
        format!("linux-modules-extra-{kernel}"),
    ] {
        #[expect(
            clippy::disallowed_methods,
            reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
        )]
        let mut show = Command::new("apt-cache");
        show.args(["show", &candidate]);
        if !show
            .output()
            .map_err(|source| Error::Io {
                stage: "inspect Ubuntu ZFS module packages",
                source,
            })?
            .status
            .success()
        {
            continue;
        }
        if installed_package_files(&candidate)?
            .is_some_and(|files| package_has_zfs_module(&files, kernel))
        {
            package = Some(candidate);
            break;
        }
        let scratch = staging_directory(staging)?;
        if let Err(error) = run_apt(
            "download Ubuntu ZFS module package",
            ["download", &candidate],
            Some(scratch.path()),
        ) {
            download_error = Some(error);
            continue;
        }
        let archive = fs::read_dir(scratch.path())
            .map_err(|source| Error::Io {
                stage: "inspect downloaded Ubuntu ZFS module package",
                source,
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension() == Some(OsStr::new("deb")));
        let Some(archive) = archive else {
            return Err(Error::Verification(format!(
                "downloaded Ubuntu ZFS module package {candidate} contained no Debian archive"
            )));
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
        )]
        let mut contents = Command::new("dpkg-deb");
        contents.args(["-c"]).arg(&archive);
        let output = run_command(
            "inspect downloaded Ubuntu ZFS module package",
            &mut contents,
        )?;
        if package_has_zfs_module(&String::from_utf8_lossy(&output.stdout), kernel) {
            package = Some(candidate);
            break;
        }
    }
    let package = package.ok_or_else(|| {
        download_error.unwrap_or_else(|| refuse(STAGE, format!(
                "Ubuntu has no packaged ZFS module for the running kernel {kernel}; install a supported Ubuntu kernel and retry"
            )))
    })?;
    without_man_db_update(&paths.man_db_auto_update, || {
        run_command(
            "install ZFS packages",
            &mut PackageManager::Apt.install(["zfsutils-linux", &package]),
        )
    })?;
    let files = command_stdout(
        "verify installed Ubuntu ZFS module package",
        "dpkg-query",
        ["-L", &package],
    )?;
    if package_has_zfs_module(&files, kernel) {
        Ok(())
    } else {
        Err(refuse(
            STAGE,
            format!(
                "Installed package {package} does not supply the ZFS module for running kernel {kernel}"
            ),
        ))
    }
}

fn command_stdout<const N: usize>(
    stage: &str,
    program: &str,
    args: [&str; N],
) -> Result<String, Error> {
    let output = run_host(stage, program, args)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn set_and_verify_zfs_arc_max(paths: &InstallPaths, cap: u64) -> Result<(), Error> {
    let path = &paths.zfs_module.join("parameters/zfs_arc_max");
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|source| Error::Io {
            stage: "apply ZFS ARC limit",
            source,
        })?;
    file.write_all(cap.to_string().as_bytes())
        .map_err(|source| Error::Io {
            stage: "apply ZFS ARC limit",
            source,
        })?;
    let observed = fs::read_to_string(path).map_err(|source| Error::Io {
        stage: "verify ZFS ARC limit",
        source,
    })?;
    if observed.trim() == cap.to_string() {
        Ok(())
    } else {
        Err(Error::Verification(format!(
            "loaded ZFS module reports zfs_arc_max={} instead of the required {cap}",
            observed.trim()
        )))
    }
}

fn validate_zfs(paths: &InstallPaths, place: PoolPlace) -> Result<(), Error> {
    require_host_root_room(place)?;
    let stage = staging_directory(&paths.staging_dir)?;
    let backing = stage.path().join("backing");
    write_private(&backing, b"", "create ZFS smoke backing file")?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let mut allocate = Command::new("fallocate");
    allocate
        .args(["-l", &ZFS_SMOKE_BYTES.to_string()])
        .arg(&backing);
    run_command("preallocate ZFS smoke backing file", &mut allocate)?;
    let metadata = backing.metadata().map_err(|source| Error::Io {
        stage: "inspect ZFS smoke backing file",
        source,
    })?;
    if metadata.blocks().saturating_mul(POSIX_STAT_BLOCK_BYTES) < ZFS_SMOKE_BYTES {
        return Err(Error::Verification(format!(
            "ZFS smoke backing file {} is sparse",
            backing.display()
        )));
    }
    let root = fs::metadata("/").map_err(|source| Error::Io {
        stage: "inspect host-root filesystem",
        source,
    })?;
    if metadata.dev() != root.dev() {
        return Err(Error::Verification(format!(
            "ZFS smoke backing file {} is not on the host root filesystem",
            backing.display()
        )));
    }
    validate_zfs_pool(stage)
}

fn validate_zfs_pool(stage: tempfile::TempDir) -> Result<(), Error> {
    let pool = format!(
        "ployz-smoke-{}",
        stage
            .path()
            .file_name()
            .expect("temporary directory name")
            .to_string_lossy()
    );
    // ZFS may own this backing file as soon as creation is attempted. A persistent path
    // cannot unlink it on error or unwind; only positively verified cleanup may delete it.
    let directory = stage.keep();
    let backing = directory.join("backing");
    let mut pool_created = false;
    let result = (|| {
        #[expect(
            clippy::disallowed_methods,
            reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
        )]
        let mut create = Command::new("zpool");
        create
            .args(["create", "-f", "-m", "none", "-o", "cachefile=none", &pool])
            .arg(&backing);
        run_command("create temporary ZFS smoke Pool", &mut create)?;
        pool_created = true;
        run_host(
            "query temporary ZFS smoke Pool",
            "zpool",
            ["list", "-Hp", "-o", "name,size,alloc,free", &pool],
        )?;
        run_host(
            "query temporary ZFS smoke dataset",
            "zfs",
            ["list", "-Hp", "-o", "name,mountpoint", &pool],
        )?;
        Ok(())
    })();
    let cleanup = cleanup_zfs_smoke(&pool, &backing, pool_created)
        .and_then(|()| {
            fs::remove_dir(&directory).map_err(|source| Error::Io {
                stage: "remove temporary ZFS smoke directory",
                source,
            })
        })
        .map_err(|error| {
            Error::Verification(format!(
                "{error}; ZFS smoke backing directory retained at {} for inspection",
                directory.display(),
                error = ployz_core::error_chain::inline(&error),
            ))
        });
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(Error::Verification(format!(
            "{cleanup} (after: {error})",
            cleanup = ployz_core::error_chain::inline(&cleanup),
            error = ployz_core::error_chain::inline(&error),
        ))),
    }
}

#[cfg(test)]
mod tests;

fn cleanup_zfs_smoke(pool: &str, backing: &Path, pool_created: bool) -> Result<(), Error> {
    let existing_pool = if pool_created {
        true
    } else {
        command_stdout(
            "inspect temporary ZFS smoke Pool after failed creation",
            "zpool",
            ["list", "-H", "-o", "name"],
        )?
        .lines()
        .any(|name| name == pool)
    };
    if existing_pool {
        #[expect(
            clippy::disallowed_methods,
            reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
        )]
        let mut destroy = Command::new("zpool");
        destroy.args(["destroy", "-f", pool]);
        run_command("destroy temporary ZFS smoke Pool", &mut destroy)?;
    }
    let pools = command_stdout(
        "verify temporary ZFS smoke Pool cleanup",
        "zpool",
        ["list", "-H", "-o", "name"],
    )?;
    if pools.lines().any(|name| name == pool) {
        return Err(Error::Verification(format!(
            "Temporary ZFS smoke Pool {pool} remains after destroy"
        )));
    }
    let datasets = command_stdout(
        "verify temporary ZFS smoke dataset cleanup",
        "zfs",
        ["list", "-H", "-o", "name"],
    )?;
    if datasets.lines().any(|name| {
        name == pool
            || name
                .strip_prefix(pool)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }) {
        return Err(Error::Verification(format!(
            "Temporary ZFS smoke dataset {pool} remains after destroy"
        )));
    }
    fs::remove_file(backing).map_err(|source| Error::Io {
        stage: "remove temporary ZFS smoke backing file",
        source,
    })
}
