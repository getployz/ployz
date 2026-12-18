//! Explicit Machine host preparation and systemd lifecycle management.

use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use tokio::time::timeout;
use tonic::transport::Endpoint;

use crate::{
    filesystem::{MACHINE_API_SOCKET_MODE, PLOYZ_DIR_MODE, atomic_write},
    units::Unit,
};
use ployz_core::{
    ContractDescription, DescribeContractRequest, MachineRpcClient, MachineVersion,
    NETWORK_CONFLICT_EXIT_STATUS, op,
    probe_document::{DockerFacts, DockerStep, PackageSystem},
};
use ployz_host::{docker_blockers, docker_fix, docker_refusal, read_docker};

use super::os_release;
use super::packages::PackageManager;
use super::release::{fetch, installed_release};
use super::{
    Error, InstallPaths, PLOYZ_USER, command_exists, failure, refuse, run_apt, run_host, systemctl,
};

// Guards a wedged child, not latency: its fsyncs can take seconds each on a busy disk.
pub(super) const INSTALL_UNITS_TIMEOUT: Duration = Duration::from_secs(60);
const USAGE_ERROR: i32 = 2;

/// Docker's RHEL 9 repository, for Amazon Linux: get.docker.com refuses it and its own Docker
/// is too old. `$releasever` is pinned because Amazon Linux's is 2023.
const DOCKER_CE_REPO: &str = "[docker-ce-stable]
name=Docker CE Stable - $basearch
baseurl=https://download.docker.com/linux/rhel/9/$basearch/stable
enabled=1
gpgcheck=1
gpgkey=https://download.docker.com/linux/rhel/gpg
";

pub(super) fn install_prerequisites() -> Result<(), Error> {
    if command_exists("curl") {
        return Ok(());
    }
    if command_exists("apt-get") {
        run_apt(
            "refresh packages for prerequisites",
            ["update", "-qq"],
            None,
        )?;
        run_apt(
            "install prerequisites",
            ["install", "-y", "-qq", "curl", "ca-certificates"],
            None,
        )?;
    } else if command_exists("dnf") {
        run_host(
            "install prerequisites",
            "dnf",
            ["install", "-y", "curl", "ca-certificates"],
        )?;
    } else if command_exists("yum") {
        run_host(
            "install prerequisites",
            "yum",
            ["install", "-y", "curl", "ca-certificates"],
        )?;
    } else if command_exists("pacman") {
        run_host(
            "install prerequisites",
            "pacman",
            ["-Sy", "--noconfirm", "curl", "ca-certificates"],
        )?;
    } else if command_exists("zypper") {
        run_host(
            "install prerequisites",
            "zypper",
            ["--non-interactive", "install", "curl", "ca-certificates"],
        )?;
    } else {
        return Err(Error::Command {
            stage: "install prerequisites".into(),
            message: "curl is required and no supported package manager was found".into(),
        });
    }
    Ok(())
}

pub(super) fn create_user_and_directories(
    group_user: Option<&str>,
    paths: &InstallPaths,
) -> Result<(), Error> {
    if !service_account_exists("inspect Ployz service account")? {
        run_host(
            "create Ployz service account",
            "useradd",
            [
                "--system",
                "--home-dir",
                "/nonexistent",
                "--shell",
                "/usr/sbin/nologin",
                "--user-group",
                PLOYZ_USER,
            ],
        )?;
    }
    if let Some(user) = group_user {
        run_host(
            "add operator to Ployz group",
            "gpasswd",
            ["--add", user, PLOYZ_USER],
        )?;
    }
    let (data, run) = directory_arguments(paths);
    let mode = format!("{PLOYZ_DIR_MODE:04o}");
    run_host(
        "create Ployz directories",
        "install",
        [
            "-d", "-m", &mode, "-o", PLOYZ_USER, "-g", PLOYZ_USER, &data, &run,
        ],
    )?;
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
)]
fn service_account_exists(stage: &'static str) -> Result<bool, Error> {
    Command::new("id")
        .arg(PLOYZ_USER)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .map_err(|source| Error::Io { stage, source })
}

/// The data and run directories `install -d` creates, spelled as the installer was handed them.
fn directory_arguments(paths: &InstallPaths) -> (String, String) {
    let data = paths.layout.data_dir().to_string_lossy().into_owned();
    // ployz.socket recreates run_dir on boot, but the installer's MutationGate needs it before the units exist.
    let run = paths.layout.run_dir().to_string_lossy().into_owned();
    (data, run)
}

pub(super) fn verify_software_prerequisites(paths: &InstallPaths) -> Result<(), Error> {
    if !command_exists("dockerd") {
        return Err(Error::Command {
            stage: "software-only preflight".into(),
            message: "Docker is not installed; run ployzd install without --software-only first"
                .into(),
        });
    }
    if !service_account_exists("software-only preflight")? {
        return Err(Error::Command {
            stage: "software-only preflight".into(),
            message: "the Ployz service account is missing; run ployzd install without --software-only first".into(),
        });
    }
    for path in [paths.layout.data_dir(), paths.layout.run_dir()] {
        if !path.is_dir() {
            return Err(Error::Command {
                stage: "software-only preflight".into(),
                message: format!(
                    "{} is missing; run ployzd install without --software-only first",
                    path.display()
                ),
            });
        }
    }
    Ok(())
}

pub(super) async fn install_units(paths: &InstallPaths) -> Result<(), Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "INSTALL_UNITS_TIMEOUT, and kill_on_drop past it"
    )]
    let mut command = tokio::process::Command::new(paths.daemon());
    command
        .arg("install-units")
        .arg("--bin-dir")
        .arg(&paths.bin_dir)
        .arg("--run-dir")
        .arg(paths.layout.run_dir())
        .arg("--systemd-dir")
        .arg(&paths.systemd_dir)
        .kill_on_drop(true);
    let stage = "write systemd units with the installed release";
    let output = timeout(INSTALL_UNITS_TIMEOUT, command.output())
        .await
        .map_err(|_| Error::Command {
            stage: stage.into(),
            message: format!("timed out after {}s", INSTALL_UNITS_TIMEOUT.as_secs()),
        })?
        .map_err(|source| Error::Io { stage, source })?;
    match output.status.code() {
        Some(0) => Ok(()),
        // Releases before install-units reject the subcommand as a usage error.
        Some(USAGE_ERROR) => {
            write_units(&paths.bin_dir, paths.layout.run_dir(), &paths.systemd_dir)
        }
        _ => Err(Error::Command {
            stage: stage.into(),
            message: failure(&output),
        }),
    }
}

/// Writes this release's systemd unit files without contacting systemd.
///
/// # Errors
///
/// Returns the first unit directory, file, or legacy unit removal that failed.
pub fn write_units(bin_dir: &Path, run_dir: &Path, systemd_dir: &Path) -> Result<(), Error> {
    fs::create_dir_all(systemd_dir).map_err(|source| Error::Io {
        stage: "create systemd unit directory",
        source,
    })?;
    write_file_atomically(
        &systemd_dir.join(Unit::Ployz.name()),
        &machine_daemon_service_unit(bin_dir),
        "write Machine daemon service unit",
    )?;
    write_file_atomically(
        &systemd_dir.join(Unit::PloyzSocket.name()),
        &machine_api_socket_unit(run_dir),
        "write Machine API socket unit",
    )?;
    write_file_atomically(
        &systemd_dir.join(Unit::VolumePluginSocket.name()),
        &volume_plugin_socket_unit(),
        "write Volume plugin socket unit",
    )?;
    write_file_atomically(
        &systemd_dir.join(Unit::VolumePluginService.name()),
        &volume_plugin_service_unit(bin_dir),
        "write Volume plugin service unit",
    )?;
    remove_legacy_observe_unit(systemd_dir)
}

pub(super) fn remove_unknown_retired(running: &RunningDaemon) -> Result<(), Error> {
    crate::network::remove_unknown_retired(&running.0).map_err(|error| Error::Command {
        stage: "remove reset fence".into(),
        message: ployz_core::error_chain::inline(&error),
    })
}

pub(super) fn activate_units() -> Result<(), Error> {
    systemctl("reload systemd units", ["daemon-reload"])?;
    systemctl("enable daemon", ["enable", Unit::Ployz.name()])?;
    systemctl(
        "enable Machine API socket",
        ["enable", "--now", Unit::PloyzSocket.name()],
    )?;
    systemctl(
        "enable volume plugin socket",
        ["enable", "--now", Unit::VolumePluginSocket.name()],
    )?;
    Ok(())
}

fn machine_daemon_service_unit(bin_dir: &Path) -> String {
    let bin = bin_dir.display();
    let socket = Unit::PloyzSocket.name();
    format!(
        "\
[Unit]
Description=Ployz Machine daemon
After=network-online.target docker.service {socket}
Wants=network-online.target
Requires={socket}

[Service]
Type=notify
ExecStart={bin}/ployzd
# Set PLOYZ_LOG=debug in /etc/default/ployz to raise verbosity.
EnvironmentFile=-/etc/default/ployz
TimeoutStartSec=20
TimeoutStopSec=15
Restart=always
RestartPreventExitStatus={NETWORK_CONFLICT_EXIT_STATUS}
RestartSec=2
NoNewPrivileges=true
ProtectSystem=full
ProtectControlGroups=true
ProtectHome=read-only
ProtectKernelTunables=true
ReadWritePaths=-/proc/sys/net/bridge
PrivateTmp=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictNamespaces=true

[Install]
WantedBy=multi-user.target
"
    )
}

/// Any connect starts `ployz.service`; stopping the daemon on purpose means
/// stopping this socket too. `ExecStartPre` restores the `ployz` group on the
/// runtime directory, which systemd would otherwise create as root-only on boot.
fn machine_api_socket_unit(run_dir: &Path) -> String {
    let run = run_dir.display();
    format!(
        "\
[Unit]
Description=Ployz Machine API socket

[Socket]
ExecStartPre=/usr/bin/install -d -m {PLOYZ_DIR_MODE:04o} -o {PLOYZ_USER} -g {PLOYZ_USER} {run}
ListenStream={run}/ployz.sock
SocketMode={MACHINE_API_SOCKET_MODE:04o}
SocketGroup={PLOYZ_USER}
Accept=no

[Install]
WantedBy=sockets.target
"
    )
}

fn volume_plugin_socket_unit() -> String {
    let service = Unit::VolumePluginService.name();
    format!(
        "\
[Unit]
Description=Ployz Docker Volume plugin socket
Before=docker.service

[Socket]
ListenStream={}
SocketMode=0660
DirectoryMode=0755
Accept=no
Service={service}

[Install]
WantedBy=sockets.target
",
        crate::VOLUME_PLUGIN_SOCKET
    )
}

fn volume_plugin_service_unit(bin_dir: &Path) -> String {
    let bin = bin_dir.display();
    let socket = Unit::VolumePluginSocket.name();
    format!(
        "\
[Unit]
Description=Ployz Docker Volume plugin
Before=docker.service
After=zfs-import.target zfs-mount.service {socket}
Requires={socket} docker.service

[Service]
Type=simple
ExecStart={bin}/ployzd volume-plugin
Sockets={socket}
EnvironmentFile=-/etc/default/ployz
Restart=on-failure
RestartSec=2
NoNewPrivileges=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=true
"
    )
}

/// The daemon writes the Observe Store as a runtime unit, which a
/// leftover `/etc` copy would shadow.
fn remove_legacy_observe_unit(systemd_dir: &Path) -> Result<(), Error> {
    for path in [
        systemd_dir
            .join("multi-user.target.wants")
            .join(Unit::Observe.name()),
        systemd_dir.join(Unit::Observe.name()),
    ] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(Error::Io {
                    stage: "remove legacy Log Store unit",
                    source,
                });
            }
        }
    }
    Ok(())
}

pub(super) fn write_file_atomically(
    path: &Path,
    content: &str,
    stage: &'static str,
) -> Result<(), Error> {
    atomic_write(path, content.as_bytes(), 0o644).map_err(|source| Error::Io { stage, source })
}

pub(super) async fn install_docker(paths: &InstallPaths, replace: bool) -> Result<(), Error> {
    if ployz_host::dockerd().is_some() {
        return enable_live_restore(paths);
    }
    let started = std::time::Instant::now();
    remove_leftovers(replace)?;
    install_docker_packages(paths).await?;
    configure_and_restart(paths)?;
    super::finished("Installed Docker", started);
    Ok(())
}

/// Removes what a distribution's Docker left installed after its engine was removed, such as
/// Debian 13's docker-cli and docker-buildx: Docker's packages hold the same files, so its
/// installer fails on them. Other packages that need them go too only when `replace` agrees.
fn remove_leftovers(replace: bool) -> Result<(), Error> {
    let (system, distro) = if command_exists("dpkg-query") {
        (PackageSystem::Deb, &ployz_host::DISTRO_DOCKER_DEB[..])
    } else if command_exists("rpm") {
        (PackageSystem::Rpm, &ployz_host::DISTRO_DOCKER_RPM[..])
    } else {
        return Ok(());
    };
    let leftovers = ployz_host::installed(system, distro);
    if leftovers.is_empty() {
        return Ok(());
    }
    let takes = ployz_host::removal_takes(system, &leftovers);
    println!("{}", leftover_note(&leftovers, takes.as_deref(), replace)?);
    remove_packages(&[leftovers, takes.unwrap_or_default()].concat())
}

fn leftover_note(
    leftovers: &[String],
    takes: Option<&[String]>,
    replace: bool,
) -> Result<String, Error> {
    let listed = leftovers.join(", ");
    let Some(takes) = takes else {
        return Err(refuse(
            STAGE,
            format!(
                "Docker's packages can't install beside {listed}, and Ployz couldn't tell what else removing them would remove. Remove them yourself and run this again."
            ),
        ));
    };
    let from_docker = leftovers
        .iter()
        .any(|package| package.starts_with("docker") || package.starts_with("moby"));
    let and_takes = if takes.is_empty() {
        String::new()
    } else {
        format!(", and {}", which_need(takes))
    };
    match (from_docker, takes.is_empty(), replace) {
        (true, true, _) => Ok(format!("Removing {listed}, left from an earlier Docker")),
        (true, false, true) => Ok(format!(
            "Removing {listed}, left from an earlier Docker{and_takes}"
        )),
        (false, _, true) => Ok(format!("Removing {listed}{and_takes}")),
        (true, false, false) => Err(refuse(
            STAGE,
            format!(
                "Docker's packages can't install beside {listed}, left from an earlier Docker. Removing them would also remove {}. Run this again with --replace-docker to remove them all.",
                which_need(takes)
            ),
        )),
        (false, _, false) => Err(refuse(
            STAGE,
            format!(
                "Docker's packages can't install beside {listed}, which something other than Docker may be using. Run this again with --replace-docker to remove {}{and_takes}.",
                if leftovers.len() == 1 { "it" } else { "them" }
            ),
        )),
    }
}

fn which_need(takes: &[String]) -> String {
    let need = if takes.len() == 1 { "needs" } else { "need" };
    format!("{}, which {need} them", takes.join(", "))
}

fn package_manager() -> PackageManager {
    if command_exists("apt-get") {
        PackageManager::Apt
    } else {
        PackageManager::Dnf
    }
}

fn remove_packages(packages: &[String]) -> Result<(), Error> {
    if packages.is_empty() {
        return Ok(());
    }
    super::run_command(
        "remove Docker packages",
        &mut package_manager().remove(packages),
    )?;
    Ok(())
}

async fn install_docker_packages(paths: &InstallPaths) -> Result<(), Error> {
    if os_release::read(&paths.os_release)?.is_amazon_linux() {
        write_file_atomically(
            &paths.yum_repos_dir.join("ployz-docker-ce.repo"),
            DOCKER_CE_REPO,
            "add Docker's repository",
        )?;
        run_host(
            "install Docker",
            "dnf",
            [
                "install",
                "-y",
                "docker-ce",
                "docker-ce-cli",
                "containerd.io",
                "docker-buildx-plugin",
            ],
        )?;
        systemctl("enable Docker", ["enable", "docker"])?;
        Ok(())
    } else {
        run_docker_script().await
    }
}

fn configure_and_restart(paths: &InstallPaths) -> Result<(), Error> {
    write_docker_config(&paths.docker_config)?;
    // A Docker removed just before (`apt-get remove docker.io`) leaves docker.socket
    // running. The new package changes its unit under it, which strands it without a
    // listening socket, so docker.service fails to start until rate-limited.
    systemctl(
        "clear Docker failure",
        ["reset-failed", "docker.socket", "docker.service"],
    )?;
    systemctl(
        "restart Docker",
        ["restart", "docker.socket", "docker.service"],
    )?;
    verify_docker(paths)
}

pub(super) fn check_docker(
    paths: &InstallPaths,
    replace: bool,
) -> Result<Option<Vec<DockerStep>>, Error> {
    let (docker, unread) = read_docker();
    if let Some(error) = unread {
        return Err(error.into());
    }
    let blockers = docker_blockers(&docker, &os_release::read(&paths.os_release)?);
    if blockers.is_empty() {
        return Ok(None);
    }
    match docker_fix(&docker, &blockers) {
        Some(steps) if replace => Ok(Some(steps)),
        fix => Err(refuse(STAGE, docker_refusal(&blockers, fix.is_some()))),
    }
}

pub(super) async fn fix_docker(paths: &InstallPaths, steps: &[DockerStep]) -> Result<(), Error> {
    let started = std::time::Instant::now();
    install_prerequisites()?;
    let mut restart = false;
    for step in steps {
        match step {
            DockerStep::Replace { remove, takes } => {
                match (remove.is_empty(), takes.is_empty()) {
                    (true, _) => {}
                    (false, true) => println!("Removing {}", remove.join(", ")),
                    (false, false) => {
                        println!("Removing {}, and {}", remove.join(", "), which_need(takes));
                    }
                }
                remove_packages(&[remove.as_slice(), takes.as_slice()].concat())?;
                install_docker_packages(paths).await?;
                restart = true;
            }
            DockerStep::SwapBuildx { remove } => {
                remove_packages(remove)?;
                let manager = package_manager();
                if manager == PackageManager::Apt {
                    super::run_apt(
                        "refresh packages for Docker Buildx",
                        ["update", "-qq"],
                        None,
                    )?;
                }
                super::run_command(
                    "install Docker Buildx",
                    &mut manager.install(["docker-buildx-plugin"]),
                )?;
            }
            DockerStep::TurnOnImageStore => restart = true,
        }
    }
    if restart {
        configure_and_restart(paths)?;
    } else {
        verify_docker(paths)?;
    }
    super::finished("Replaced Docker", started);
    Ok(())
}

fn write_docker_config(path: &Path) -> Result<(), Error> {
    let mut config = read_docker_config(path)?;
    let features = config
        .entry("features")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let serde_json::Value::Object(features) = features {
        features.insert(
            "containerd-snapshotter".into(),
            serde_json::Value::Bool(true),
        );
    } else {
        *features = serde_json::json!({ "containerd-snapshotter": true });
    }
    config.insert("live-restore".into(), serde_json::Value::Bool(true));
    if !config.contains_key("log-driver") {
        config.insert("log-driver".into(), "json-file".into());
        config.insert(
            "log-opts".into(),
            serde_json::json!({ "max-size": "10m", "max-file": "3" }),
        );
    }
    write_docker_config_map(path, config)
}

fn read_docker_config(path: &Path) -> Result<serde_json::Map<String, serde_json::Value>, Error> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(serde_json::Map::new()),
        Ok(text) => serde_json::from_str(&text).map_err(|error| {
            refuse(
                STAGE,
                format!(
                    "Ployz can't change Docker's settings because {} isn't a JSON object ({error}). Fix the file and run this again.",
                    path.display()
                ),
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(source) => Err(Error::Io {
            stage: "read Docker configuration",
            source,
        }),
    }
}

fn write_docker_config_map(
    path: &Path,
    config: serde_json::Map<String, serde_json::Value>,
) -> Result<(), Error> {
    let parent = path.parent().ok_or_else(|| {
        Error::Verification(format!(
            "Docker config path {} has no parent",
            path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| Error::Io {
        stage: "create Docker configuration directory",
        source,
    })?;
    write_file_atomically(
        path,
        &format!("{:#}\n", serde_json::Value::Object(config)),
        "write Docker configuration",
    )
}

fn enable_live_restore(paths: &InstallPaths) -> Result<(), Error> {
    if !live_restore_off()? {
        return Ok(());
    }
    let path = &paths.docker_config;
    let mut config = read_docker_config(path)?;
    config.insert("live-restore".into(), serde_json::Value::Bool(true));
    write_docker_config_map(path, config)?;
    systemctl("reload Docker", ["reload", "docker.service"])?;
    if live_restore_off()? {
        return Err(refuse(
            STAGE,
            format!(
                "Ployz turned on live-restore in {}, but Docker still reports it off after a reload. Check sudo journalctl -u docker for why Docker refused it, fix that and run this again.",
                path.display()
            ),
        ));
    }
    println!("Turned on Docker's live-restore");
    Ok(())
}

fn live_restore_off() -> Result<bool, Error> {
    let (docker, unread) = read_docker();
    if let Some(error) = unread {
        return Err(error.into());
    }
    Ok(matches!(
        docker,
        DockerFacts::Present {
            live_restore: Some(false),
            ..
        }
    ))
}

const STAGE: &str = "checking Docker";

pub(super) fn verify_docker(paths: &InstallPaths) -> Result<(), Error> {
    let (docker, unread) = read_docker();
    if let Some(error) = unread {
        return Err(error.into());
    }
    let blockers = docker_blockers(&docker, &os_release::read(&paths.os_release)?);
    if blockers.is_empty() {
        Ok(())
    } else {
        Err(refuse(STAGE, docker_refusal(&blockers, false)))
    }
}

async fn run_docker_script() -> Result<(), Error> {
    let script = fetch("https://get.docker.com", "download Docker installer").await?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let mut command = Command::new("bash");
    command.args(["-o", "pipefail"]);
    command.stdin(Stdio::piped());
    let mut child = command.spawn().map_err(|source| Error::Io {
        stage: "start Docker installer",
        source,
    })?;
    child
        .stdin
        .take()
        .ok_or_else(|| {
            Error::Verification("Docker installer standard input was unavailable".into())
        })?
        .write_all(&script)
        .map_err(|source| Error::Io {
            stage: "send Docker installer",
            source,
        })?;
    let status = child.wait().map_err(|source| Error::Io {
        stage: "wait for Docker installer",
        source,
    })?;
    if !status.success() {
        return Err(Error::Command {
            stage: "install Docker".into(),
            message: format!("exited with {status}"),
        });
    }
    Ok(())
}

pub(super) struct RunningDaemon(ContractDescription);

pub(super) async fn verify_running_daemon(
    paths: &InstallPaths,
    target: &MachineVersion,
) -> Result<RunningDaemon, Error> {
    systemctl(
        "check daemon readiness",
        ["is-active", "--quiet", Unit::Ployz.name()],
    )?;
    let pid = daemon_main_pid()?;
    let running =
        fs::metadata(paths.proc_dir.join(pid.to_string()).join("exe")).map_err(|source| {
            Error::Io {
                stage: "inspect running daemon executable",
                source,
            }
        })?;
    let installed = fs::metadata(paths.daemon()).map_err(|source| Error::Io {
        stage: "inspect installed daemon executable",
        source,
    })?;
    if (running.dev(), running.ino()) != (installed.dev(), installed.ino()) {
        return Err(Error::Verification(format!(
            "{} is active but does not run the activated daemon executable",
            Unit::Ployz.name()
        )));
    }
    match installed_release(paths).await? {
        Some(observed) if &observed == target => {}
        Some(observed) => Err(Error::Verification(format!(
            "activated daemon reported {observed}, expected {target}"
        )))?,
        None => {
            return Err(Error::Verification(
                "activated daemon no longer reports a valid version".into(),
            ));
        }
    }
    verify_daemon_contract(&paths.socket(), target)
        .await
        .map(RunningDaemon)
}

/// The process systemd currently runs as `ployz.service`'s main process.
pub(super) fn daemon_main_pid() -> Result<u32, Error> {
    let output = systemctl(
        "inspect running daemon",
        ["show", "--property=MainPID", "--value", Unit::Ployz.name()],
    )?;
    let pid = String::from_utf8_lossy(&output.stdout);
    let pid = pid.trim();
    match pid.parse() {
        Ok(0) | Err(_) => Err(Error::Verification(format!(
            "{} did not report a daemon process ID ({pid:?})",
            Unit::Ployz.name()
        ))),
        Ok(pid) => Ok(pid),
    }
}

/// Prove the Machine API on `socket` answers as `target`.
pub(super) async fn verify_daemon_contract(
    socket: &Path,
    target: &MachineVersion,
) -> Result<ContractDescription, Error> {
    let endpoint =
        Endpoint::from_shared(format!("unix:{}", socket.display())).map_err(|error| {
            Error::Verification(format!(
                "invalid Machine API socket address: {error}",
                error = ployz_core::error_chain::inline(&error),
            ))
        })?;
    let channel = tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect())
        .await
        .map_err(|_| Error::Verification("Machine API readiness timed out after 10s".into()))?
        .map_err(|error| {
            Error::Verification(format!(
                "Machine API is not ready: {error}",
                error = ployz_core::error_chain::inline(&error),
            ))
        })?;
    let payload = op::DescribeContract::into_request(DescribeContractRequest {})
        .encode()
        .map_err(|error| {
            Error::Verification(format!(
                "encode readiness request: {}",
                ployz_core::error_chain::inline(&error)
            ))
        })?;
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        MachineRpcClient::new(channel).describe_contract(tonic::Request::new(payload)),
    )
    .await
    .map_err(|_| Error::Verification("Machine API readiness timed out after 10s".into()))?
    .map_err(|error| {
        Error::Verification(format!(
            "Machine API is not ready: {error}",
            error = ployz_core::error_chain::inline(&error),
        ))
    })?
    .into_inner()
    .decode_response()
    .and_then(|response| response.decode::<op::DescribeContract>())
    .map_err(|error| {
        Error::Verification(format!(
            "decode readiness response: {}",
            ployz_core::error_chain::inline(&error)
        ))
    })?;
    require_running_version(&response.daemon_version, target)?;
    Ok(response)
}

fn require_running_version(observed: &str, target: &MachineVersion) -> Result<(), Error> {
    let observed = MachineVersion::parse(observed).map_err(|_| {
        Error::Verification(format!(
            "running Machine API reported invalid daemon version {observed:?}"
        ))
    })?;
    if &observed == target {
        Ok(())
    } else {
        Err(Error::Verification(format!(
            "running Machine API reported {observed}, expected {target}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers_take_other_packages_only_when_agreed() {
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        let leftovers = names(&["docker-cli", "runc"]);
        assert_eq!(
            leftover_note(&leftovers, Some(&[]), false).unwrap(),
            "Removing docker-cli, runc, left from an earlier Docker"
        );
        assert_eq!(
            leftover_note(&leftovers, Some(&names(&["podman"])), true).unwrap(),
            "Removing docker-cli, runc, left from an earlier Docker, and podman, which needs them"
        );
        let refusals = [
            (
                leftovers.clone(),
                Some(names(&["podman", "buildah"])),
                "would also remove podman, buildah, which need them",
            ),
            (
                leftovers.clone(),
                None,
                "couldn't tell what else removing them would remove",
            ),
            (
                names(&["containerd", "runc"]),
                Some(Vec::new()),
                "something other than Docker may be using",
            ),
        ];
        for (leftovers, takes, says) in refusals {
            let refused = leftover_note(&leftovers, takes.as_deref(), false);
            assert!(
                matches!(&refused, Err(Error::Refused { stage, message })
                    if stage == STAGE && message.contains(says)),
                "{refused:?}"
            );
        }
        assert!(leftover_note(&leftovers, None, true).is_err());
        assert_eq!(
            leftover_note(&names(&["containerd"]), Some(&[]), true).unwrap(),
            "Removing containerd"
        );
    }

    #[test]
    fn machine_api_socket_unit_listens_where_the_daemon_serves() {
        let layout = ployz_core::MachineLayout::production();
        let unit = machine_api_socket_unit(layout.run_dir());
        let listen = unit
            .lines()
            .find_map(|line| line.strip_prefix("ListenStream="))
            .unwrap();
        assert_eq!(listen, "/run/ployz/ployz.sock");
        assert_eq!(layout.socket().as_os_str(), listen);
    }

    /// Pinned from `machine_api_socket_unit` and the `install -d` arguments as `main` built them
    /// from the same typed roots, which the standard-path guard accepts.
    #[test]
    fn accepted_roots_keep_their_spelling_in_the_socket_unit_and_install_arguments() {
        let repeated = InstallPaths::system("/var//lib/ployz", "/run//ployz");
        assert_eq!(
            machine_api_socket_unit(repeated.layout.run_dir()),
            "\
[Unit]
Description=Ployz Machine API socket

[Socket]
ExecStartPre=/usr/bin/install -d -m 0750 -o ployz -g ployz /run//ployz
ListenStream=/run//ployz/ployz.sock
SocketMode=0660
SocketGroup=ployz
Accept=no

[Install]
WantedBy=sockets.target
"
        );
        assert_eq!(
            directory_arguments(&repeated),
            ("/var//lib/ployz".to_owned(), "/run//ployz".to_owned())
        );

        let trailing = InstallPaths::system("/var/lib/ployz/", "/run/ployz/");
        assert_eq!(
            machine_api_socket_unit(trailing.layout.run_dir()),
            "\
[Unit]
Description=Ployz Machine API socket

[Socket]
ExecStartPre=/usr/bin/install -d -m 0750 -o ployz -g ployz /run/ployz/
ListenStream=/run/ployz//ployz.sock
SocketMode=0660
SocketGroup=ployz
Accept=no

[Install]
WantedBy=sockets.target
"
        );
        assert_eq!(
            directory_arguments(&trailing),
            ("/var/lib/ployz/".to_owned(), "/run/ployz/".to_owned())
        );
    }

    /// Pinned from `main`: an installed Machine keeps these bytes until its next `install-units`.
    #[test]
    fn installed_unit_files_keep_their_exact_text() {
        assert_eq!(
            machine_daemon_service_unit(Path::new("/usr/local/bin")),
            "\
[Unit]
Description=Ployz Machine daemon
After=network-online.target docker.service ployz.socket
Wants=network-online.target
Requires=ployz.socket

[Service]
Type=notify
ExecStart=/usr/local/bin/ployzd
# Set PLOYZ_LOG=debug in /etc/default/ployz to raise verbosity.
EnvironmentFile=-/etc/default/ployz
TimeoutStartSec=20
TimeoutStopSec=15
Restart=always
RestartPreventExitStatus=78
RestartSec=2
NoNewPrivileges=true
ProtectSystem=full
ProtectControlGroups=true
ProtectHome=read-only
ProtectKernelTunables=true
ReadWritePaths=-/proc/sys/net/bridge
PrivateTmp=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictNamespaces=true

[Install]
WantedBy=multi-user.target
"
        );
        assert_eq!(
            volume_plugin_socket_unit(),
            "\
[Unit]
Description=Ployz Docker Volume plugin socket
Before=docker.service

[Socket]
ListenStream=/run/docker/plugins/ployz.sock
SocketMode=0660
DirectoryMode=0755
Accept=no
Service=ployz-volume-plugin.service

[Install]
WantedBy=sockets.target
"
        );
        assert_eq!(
            volume_plugin_service_unit(Path::new("/usr/local/bin")),
            "\
[Unit]
Description=Ployz Docker Volume plugin
Before=docker.service
After=zfs-import.target zfs-mount.service ployz-volume-plugin.socket
Requires=ployz-volume-plugin.socket docker.service

[Service]
Type=simple
ExecStart=/usr/local/bin/ployzd volume-plugin
Sockets=ployz-volume-plugin.socket
EnvironmentFile=-/etc/default/ployz
Restart=on-failure
RestartSec=2
NoNewPrivileges=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=true
"
        );
    }

    #[test]
    fn running_machine_api_version_must_match_the_target() {
        let target = MachineVersion::parse("1.2.3-beta.4").unwrap();
        assert!(require_running_version("1.2.3-beta.4", &target).is_ok());
        assert!(matches!(
            require_running_version("1.2.3-beta.3", &target),
            Err(Error::Verification(message))
                if message == "running Machine API reported 1.2.3-beta.3, expected 1.2.3-beta.4"
        ));
        assert!(matches!(
            require_running_version("not-a-version", &target),
            Err(Error::Verification(message))
                if message
                    == "running Machine API reported invalid daemon version \"not-a-version\""
        ));
    }

    struct DockerCase {
        name: &'static str,
        /// Whether `dockerd` is already there.
        retained: bool,
        /// `docker version`'s server version and API.
        server: &'static str,
        buildx: &'static str,
        driver_status: &'static str,
        /// `docker info`'s `LiveRestoreEnabled`.
        live_restore: bool,
        refusal: Option<&'static str>,
    }

    const STORE: &str = "[[driver-type io.containerd.snapshotter.v1]]";

    const DOCKER_CASES: [DockerCase; 9] = [
        DockerCase {
            name: "amazon-fresh",
            retained: false,
            server: "29.4.0 1.54",
            buildx: "v0.37.1",
            driver_status: STORE,
            live_restore: true,
            refusal: None,
        },
        DockerCase {
            name: "amazon-fresh-too-old",
            retained: false,
            server: "29.1.3 1.52",
            buildx: "v0.37.1",
            driver_status: STORE,
            live_restore: true,
            refusal: Some(
                "Docker 29.1.3 is too old: Ployz needs Docker 29.2 or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one.",
            ),
        },
        DockerCase {
            name: "retained-too-old",
            retained: true,
            server: "25.0.16 1.44",
            buildx: "v0.12.1",
            driver_status: "[[Backing Filesystem extfs]]",
            live_restore: true,
            refusal: Some(
                "Docker has 3 problems Ployz can't work with:\n1. Docker 25.0.16 is too old: Ployz needs Docker 29.2 or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one.\n2. Docker Buildx v0.12.1 is too old: Ployz needs Buildx 0.18 or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one.\n3. Docker isn't using the containerd image store, which Ployz needs to build and move images between Servers. Turn it on in /etc/docker/daemon.json (\"features\": {\"containerd-snapshotter\": true}) and restart Docker.",
            ),
        },
        DockerCase {
            name: "retained-debian-20.10",
            retained: true,
            server: "20.10.24+dfsg1 1.41",
            buildx: "",
            driver_status: "[[Backing Filesystem extfs]]",
            live_restore: true,
            refusal: Some(
                "Docker has 2 problems Ployz can't work with:\n1. Docker 20.10.24+dfsg1 is too old: Ployz needs Docker 29.2 or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one.\n2. Docker isn't using the containerd image store, which Ployz needs to build and move images between Servers. Turn it on in /etc/docker/daemon.json (\"features\": {\"containerd-snapshotter\": true}) and restart Docker.",
            ),
        },
        DockerCase {
            name: "retained-without-buildx",
            retained: true,
            server: "29.2.0 1.53",
            buildx: "",
            driver_status: STORE,
            live_restore: true,
            refusal: Some("docker: 'buildx' is not a docker command."),
        },
        DockerCase {
            name: "retained-old-buildx",
            retained: true,
            server: "29.2.0 1.53",
            buildx: "v0.17.1",
            driver_status: STORE,
            live_restore: true,
            refusal: Some(
                "Docker Buildx v0.17.1 is too old: Ployz needs Buildx 0.18 or newer. Upgrade Docker, or uninstall it and run this again so Ployz installs a current one.",
            ),
        },
        DockerCase {
            name: "retained-stopped",
            retained: true,
            server: "",
            buildx: "v0.37.1",
            driver_status: STORE,
            live_restore: true,
            refusal: Some(
                "Docker is installed but not running. Start it (systemctl start docker) and run this again.",
            ),
        },
        DockerCase {
            name: "retained-without-store",
            retained: true,
            server: "29.2.0 1.53",
            buildx: "v0.18.0",
            driver_status: "[[Backing Filesystem extfs]]",
            live_restore: true,
            refusal: Some(
                r#"Docker isn't using the containerd image store, which Ployz needs to build and move images between Servers. Turn it on in /etc/docker/daemon.json ("features": {"containerd-snapshotter": true}) and restart Docker."#,
            ),
        },
        DockerCase {
            name: "retained-without-live-restore",
            retained: true,
            server: "29.2.0 1.53",
            buildx: "v0.18.0",
            driver_status: STORE,
            live_restore: false,
            refusal: None,
        },
    ];

    /// A retained Docker meets the preflight and gets live-restore turned on, keeping its other
    /// settings; a fresh one is installed and then checked.
    #[tokio::test]
    async fn docker_contract() {
        use super::super::test_support::{
            fixture, run_contract_child_with_environment, write_script,
        };
        use std::{env, ffi::OsString};

        const CASE: &str = "PLOYZ_DOCKER_CONTRACT";
        if let Ok(name) = env::var(CASE) {
            let root =
                std::path::PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
            let case = DOCKER_CASES.iter().find(|case| case.name == name).unwrap();
            let result = if case.retained {
                match check_docker(&InstallPaths::at(&root), false) {
                    Ok(_) => install_docker(&InstallPaths::at(&root), false).await,
                    Err(refused) => Err(refused),
                }
            } else {
                install_docker(&InstallPaths::at(&root), false).await
            };
            match case.refusal {
                None => result.unwrap(),
                Some(refusal) => assert!(
                    matches!(&result, Err(Error::Refused { stage, message } | Error::Command { stage, message })
                        if stage == "checking Docker" && message == refusal),
                    "{result:?}"
                ),
            }
            fs::write(root.join("child-completed"), name).unwrap();
            return;
        }

        for case in &DOCKER_CASES {
            let name = case.name;
            let fixture = fixture(name);
            let root = fixture.path();
            let commands = root.join("commands");
            fs::create_dir_all(&commands).unwrap();
            fs::create_dir_all(root.join("yum.repos.d")).unwrap();
            fs::write(
                root.join("os-release"),
                "NAME=\"Amazon Linux\"\nID=\"amzn\"\nVERSION_ID=\"2023\"\n",
            )
            .unwrap();
            if case.retained {
                write_script(&commands.join("dockerd"), "exit 0");
                fs::create_dir_all(root.join("docker")).unwrap();
                fs::write(root.join("docker/daemon.json"), r#"{"log-level": "warn"}"#).unwrap();
            }
            write_script(
                &commands.join("docker"),
                &format!(
                    "case \"$1\" in\nversion) [ \"$2 $3\" = '--format {{{{.Server.Version}}}} {{{{.Server.APIVersion}}}}' ] || exit 2; [ -n '{0}' ] || exit 1; echo '{0}' ;;\nbuildx) [ -n '{1}' ] || {{ echo \"docker: 'buildx' is not a docker command.\" >&2; exit 1; }}; echo 'github.com/docker/buildx {1} 0000000' ;;\ninfo) [ \"$2 $3\" = '-f {{{{.LiveRestoreEnabled}}}} {{{{.ContainersRunning}}}} {{{{.Images}}}} {{{{.DriverStatus}}}}' ] || exit 2; live='{3}'; /bin/grep -q '\"live-restore\": true' \"$PLOYZ_INSTALLER_CONTRACT_ROOT/docker/daemon.json\" 2>/dev/null && live=true; echo \"$live 0 0 {2}\" ;;\nesac",
                    case.server, case.buildx, case.driver_status, case.live_restore
                ),
            );
            // Installing Docker puts `dockerd` on the PATH.
            write_script(
                &commands.join("dnf"),
                "echo \"$*\" >> \"$PLOYZ_INSTALLER_CONTRACT_ROOT/dnf.log\"\nprintf '#!/bin/sh\\n' > \"$PLOYZ_INSTALLER_CONTRACT_ROOT/commands/dockerd\"\n/bin/chmod 755 \"$PLOYZ_INSTALLER_CONTRACT_ROOT/commands/dockerd\"",
            );
            write_script(
                &commands.join("systemctl"),
                "echo \"$*\" >> \"$PLOYZ_INSTALLER_CONTRACT_ROOT/systemctl.log\"",
            );
            run_contract_child_with_environment(
                "installer::host::tests::docker_contract",
                root,
                OsString::from(CASE),
                OsString::from(name),
                name,
                [],
            );

            let log = |command: &str| {
                fs::read_to_string(root.join(format!("{command}.log"))).unwrap_or_default()
            };
            let repo = fs::read_to_string(root.join("yum.repos.d/ployz-docker-ce.repo"));
            let daemon_config = fs::read_to_string(root.join("docker/daemon.json"));
            if case.retained {
                assert_eq!(log("dnf"), "", "{name}");
                assert!(repo.is_err(), "{name}");
                let daemon_config: serde_json::Value =
                    serde_json::from_str(&daemon_config.unwrap()).unwrap();
                assert_eq!(
                    daemon_config.get("log-level"),
                    Some(&serde_json::json!("warn")),
                    "{name}"
                );
                if case.live_restore || case.refusal.is_some() {
                    assert_eq!(log("systemctl"), "", "{name}");
                    assert_eq!(daemon_config.get("live-restore"), None, "{name}");
                } else {
                    assert_eq!(log("systemctl"), "reload docker.service\n", "{name}");
                    assert_eq!(
                        daemon_config.get("live-restore"),
                        Some(&serde_json::Value::Bool(true)),
                        "{name}"
                    );
                }
            } else {
                // Docker's RHEL 9 repository, whatever Amazon Linux's own release is.
                assert!(
                    repo.unwrap()
                        .lines()
                        .any(|line| line.starts_with("baseurl=") && line.contains("/rhel/9/")),
                    "{name}"
                );
                let dnf = log("dnf");
                let mut words = dnf.split_whitespace();
                assert_eq!(words.next(), Some("install"), "{name}");
                let packages: Vec<_> = words.filter(|word| !word.starts_with('-')).collect();
                for package in [
                    "docker-ce",
                    "docker-ce-cli",
                    "containerd.io",
                    "docker-buildx-plugin",
                ] {
                    assert!(packages.contains(&package), "{name}: {package}");
                }
                assert_eq!(
                    log("systemctl"),
                    "enable docker\nreset-failed docker.socket docker.service\nrestart docker.socket docker.service\n",
                    "{name}"
                );
                let daemon_config: serde_json::Value =
                    serde_json::from_str(&daemon_config.unwrap()).unwrap();
                assert_eq!(
                    daemon_config.pointer("/features/containerd-snapshotter"),
                    Some(&serde_json::Value::Bool(true)),
                    "{name}"
                );
            }
        }
    }
}
