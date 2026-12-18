//! What Docker on the host is: its versions, its image store, and where it came from.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use ployz_build::MINIMUM_DOCKER_API;
use ployz_core::probe_document::{DockerFacts, DockerOrigin, PackageSystem};

use super::Error;
use super::command::{self, command_exists, error_text, run_host, systemctl};

const DOCKER_STAGE: &str = "checking Docker";

/// The distribution packages Docker's install docs say to remove first, with Debian 13's
/// split-out `docker-cli` and Ubuntu's `docker-compose-v2`.
pub const DISTRO_DOCKER_DEB: [&str; 9] = [
    "docker.io",
    "docker-doc",
    "docker-compose",
    "docker-compose-v2",
    "docker-cli",
    "docker-buildx",
    "podman-docker",
    "containerd",
    "runc",
];

/// The RPM distributions' Docker packages, Amazon Linux's `docker` among them, and Moby's.
pub const DISTRO_DOCKER_RPM: [&str; 17] = [
    "docker",
    "docker-client",
    "docker-client-latest",
    "docker-common",
    "docker-latest",
    "docker-latest-logrotate",
    "docker-logrotate",
    "docker-engine",
    "podman-docker",
    "containerd",
    "runc",
    "moby-engine",
    "moby-cli",
    "moby-buildx",
    "moby-compose",
    "moby-containerd",
    "moby-runc",
];

/// The distribution's Buildx, which holds the plugin path Docker's `docker-buildx-plugin` needs.
pub const DISTRO_BUILDX_DEB: [&str; 1] = ["docker-buildx"];
pub const DISTRO_BUILDX_RPM: [&str; 1] = ["moby-buildx"];

/// The packages of a distribution's own Docker Engine, rather than parts split out of it.
const DISTRO_ENGINES: [&str; 5] = [
    "docker.io",
    "docker",
    "docker-engine",
    "docker-latest",
    "moby-engine",
];

/// The `dockerd` this host runs Docker with: on `PATH`, or the snap's.
#[must_use]
pub fn dockerd() -> Option<PathBuf> {
    command::on_path("dockerd").or_else(|| {
        let snap = Path::new("/snap/bin/docker.dockerd");
        snap.exists().then(|| snap.to_path_buf())
    })
}

/// Docker's facts, and the failed command that kept one from being read.
pub fn read_docker() -> (DockerFacts, Option<Error>) {
    let Some(dockerd) = dockerd() else {
        return (DockerFacts::Absent, None);
    };
    // The CLI can't read the server's version only when it can't reach the daemon.
    let Ok(output) = docker_output([
        "version",
        "--format",
        "{{.Server.Version}} {{.Server.APIVersion}}",
    ]) else {
        return (DockerFacts::Stopped, None);
    };
    let (version, api) = output.split_once(' ').unwrap_or((&output, ""));
    // An Engine too old is replaced whole, so what else it can't answer is no blocker of its own.
    let current = at_least(api, MINIMUM_DOCKER_API);
    let mut unread = None;
    let mut keep = |error: Error| {
        if current && unread.is_none() {
            unread = Some(error);
        }
    };
    // e.g. `github.com/docker/buildx v0.37.1 c8d4ec2`
    let buildx = docker_output(["buildx", "version"])
        .map(|output| {
            output
                .split_whitespace()
                .nth(1)
                .unwrap_or(&output)
                .to_owned()
        })
        .map_err(&mut keep)
        .ok();
    // e.g. `true 2 14 [[driver-type io.containerd.snapshotter.v1]]`
    let info = docker_output([
        "info",
        "-f",
        "{{.LiveRestoreEnabled}} {{.ContainersRunning}} {{.Images}} {{.DriverStatus}}",
    ])
    .map_err(&mut keep)
    .ok();
    let mut fields = info.as_deref().unwrap_or_default().splitn(4, ' ');
    let live_restore = fields.next().and_then(|field| field.parse().ok());
    let running_containers = fields.next().and_then(|field| field.parse().ok());
    let images = fields.next().and_then(|field| field.parse().ok());
    let containerd_store = info.is_some().then(|| {
        fields
            .next()
            .unwrap_or_default()
            .contains("io.containerd.snapshotter.v1")
    });
    let facts = DockerFacts::Present {
        version: version.to_owned(),
        api: api.to_owned(),
        buildx,
        containerd_store,
        live_restore,
        error: unread.as_ref().map(error_text),
        origin: Some(origin(&dockerd)),
        running_containers,
        images,
    };
    (facts, unread)
}

fn docker_output<const N: usize>(args: [&str; N]) -> Result<String, Error> {
    let output = run_host(DOCKER_STAGE, "docker", args)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Why the probe doesn't ask Docker, when `docker.socket` listens and `docker.service` isn't
/// running or is still starting. A `docker` command would start the daemon and every container
/// set to restart with it. Install starts it that way, and only that start shows whether a service
/// that failed before fails again.
pub(crate) fn behind_its_socket() -> Option<&'static str> {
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

#[must_use]
pub fn at_least(version: &str, minimum: (u32, u32)) -> bool {
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= minimum,
        _ => false,
    }
}

fn origin(dockerd: &Path) -> DockerOrigin {
    let resolved = std::fs::canonicalize(dockerd).unwrap_or_else(|_| dockerd.to_path_buf());
    if [dockerd, resolved.as_path()]
        .iter()
        .any(|path| path.starts_with("/snap"))
    {
        return DockerOrigin::Snap;
    }
    for (system, program, flag) in [
        (PackageSystem::Deb, "dpkg", "-S"),
        (PackageSystem::Rpm, "rpm", "-qf"),
    ] {
        if !command_exists(program) {
            continue;
        }
        let owned = [dockerd, resolved.as_path()].iter().any(|path| {
            Command::new(program)
                .arg(flag)
                .arg(path)
                .env("LC_ALL", "C")
                .output()
                .is_ok_and(|output| output.status.success())
        });
        if owned {
            let distro = match system {
                PackageSystem::Deb => &DISTRO_DOCKER_DEB[..],
                PackageSystem::Rpm => &DISTRO_DOCKER_RPM[..],
            };
            let distro = installed(system, distro);
            let takes = removal_takes(system, &distro);
            return DockerOrigin::Package {
                system,
                distro,
                takes,
            };
        }
    }
    DockerOrigin::Unpackaged
}

/// The packages of `names` that `system` has installed, in the order given. A package manager
/// that can't be asked has none.
#[must_use]
pub fn installed(system: PackageSystem, names: &[&str]) -> Vec<String> {
    let output = match system {
        PackageSystem::Deb => Command::new("dpkg-query")
            .args(["-W", "-f=${Package} ${Status}\\n"])
            .args(names)
            .env("LC_ALL", "C")
            .output(),
        PackageSystem::Rpm => Command::new("rpm")
            .args(["-q", "--qf", "%{NAME}\\n"])
            .args(names)
            .env("LC_ALL", "C")
            .output(),
    };
    let Ok(output) = output else {
        return Vec::new();
    };
    let listed = String::from_utf8_lossy(&output.stdout);
    let present: Vec<&str> = listed
        .lines()
        .filter_map(|line| match system {
            PackageSystem::Deb => deb_installed(line),
            PackageSystem::Rpm => Some(line.trim()),
        })
        .collect();
    names
        .iter()
        .filter(|name| present.contains(name))
        .map(|name| (*name).to_owned())
        .collect()
}

/// The package a `${Package} ${Status}` line names, when dpkg leaves its files on the host.
fn deb_installed(line: &str) -> Option<&str> {
    match line.split_whitespace().collect::<Vec<_>>()[..] {
        [package, _, _, state] if !matches!(state, "not-installed" | "config-files") => {
            Some(package)
        }
        _ => None,
    }
}

/// The other installed packages removing `packages` removes with them, as `system`'s package
/// manager resolves it without changing anything. A manager that can't be asked names none.
#[must_use]
pub fn removal_takes(system: PackageSystem, packages: &[String]) -> Vec<String> {
    if packages.is_empty() {
        return Vec::new();
    }
    let removed = match system {
        PackageSystem::Deb => Command::new("apt-get")
            .args(["-s", "remove"])
            .args(packages)
            .env("LC_ALL", "C")
            .output()
            .map(|output| apt_removals(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or_default(),
        PackageSystem::Rpm => rpm_removals(packages),
    };
    removed
        .into_iter()
        .filter(|package| !packages.contains(package))
        .collect()
}

/// The packages an `apt-get -s remove` would remove, from its `Remv name [version]` lines.
fn apt_removals(simulated: &str) -> Vec<String> {
    simulated
        .lines()
        .filter_map(|line| line.strip_prefix("Remv "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(|package| package.split(':').next().unwrap_or(package).to_owned())
        .collect()
}

/// `packages` and every installed package that needs one of them, following rpm's own test
/// removal until nothing new needs what goes, as dnf would remove them together.
fn rpm_removals(packages: &[String]) -> Vec<String> {
    let mut going = packages.to_vec();
    for _ in 0..8 {
        let Ok(test) = Command::new("rpm")
            .args(["-e", "--test"])
            .args(&going)
            .env("LC_ALL", "C")
            .output()
        else {
            break;
        };
        let before = going.len();
        for name in rpm_needed_by(&String::from_utf8_lossy(&test.stderr)) {
            if !going.contains(&name) {
                going.push(name);
            }
        }
        if going.len() == before {
            break;
        }
    }
    going
}

/// The names of the installed packages an `rpm -e --test` refused over, from lines such as
/// `\tcontainerd is needed by (installed) podman-5:4.9.4-1.el9.x86_64`.
fn rpm_needed_by(refused: &str) -> Vec<String> {
    let mut needing: Vec<String> = Vec::new();
    for package in refused
        .lines()
        .filter_map(|line| line.split_once("is needed by (installed) "))
        .filter_map(|(_, rest)| rest.split_whitespace().next())
        .filter_map(rpm_name)
    {
        if !needing.iter().any(|known| known == package) {
            needing.push(package.to_owned());
        }
    }
    needing
}

/// The name in an rpm `name-[epoch:]version-release.arch`; only the name may hold a `-`.
fn rpm_name(nevra: &str) -> Option<&str> {
    let (name_version, _release) = nevra.rsplit_once('-')?;
    let (name, _version) = name_version.rsplit_once('-')?;
    Some(name)
}

/// Whether `distro` holds a distribution's own Docker Engine, rather than only parts of one
/// beside Docker's own packages.
pub(crate) fn has_distro_engine(distro: &[String]) -> bool {
    distro
        .iter()
        .any(|package| DISTRO_ENGINES.contains(&package.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_simulated_removal_names_what_goes() {
        let apt = "NOTE: This is only a simulation!\n\
            Remv podman [5.4.2+ds1-2]\n\
            Remv docker.io [26.1.5+dfsg1-9+deb13u1+b1]\n\
            Remv runc:amd64 [1.1.15+ds1-2+deb13u1]\n\
            Inst crun (1.21-1 Debian:13.8/stable [amd64])\n";
        assert_eq!(apt_removals(apt), ["podman", "docker.io", "runc"]);
        let rpm = "error: Failed dependencies:\n\
            \tcontainerd is needed by (installed) podman-5:4.9.4-1.el9.x86_64\n\
            \trunc is needed by (installed) podman-5:4.9.4-1.el9.x86_64\n\
            \trunc >= 1.1 is needed by (installed) buildah-2:1.33.7-1.el9.x86_64\n\
            \tcontainerd is needed by (installed) container-selinux-3:2.229.0-1.el9.noarch\n";
        assert_eq!(
            rpm_needed_by(rpm),
            ["podman", "buildah", "container-selinux"]
        );
    }

    #[test]
    fn dpkg_status_lines_name_only_packages_with_files() {
        for (line, expected) in [
            ("docker.io install ok installed", Some("docker.io")),
            (
                "docker-buildx install ok half-configured",
                Some("docker-buildx"),
            ),
            ("docker.io deinstall ok config-files", None),
            ("runc unknown ok not-installed", None),
            ("garbage", None),
        ] {
            assert_eq!(deb_installed(line), expected, "{line}");
        }
    }
}
