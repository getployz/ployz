use ployz_core::StoragePreparation;
use ployz_core::probe_document::{
    Blocker, BlockerCode, DockerFacts, DockerStep, HostFacts, ProbeDocument, ZfsEligibility,
};
use serde::Serialize;

use super::ProvisionError;

/// `--replace-docker`: whether it was given, and this command line again with it.
#[derive(Clone, Debug)]
pub struct DockerConsent {
    pub given: bool,
    pub rerun: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Clear,
    Fixable {
        blockers: Vec<Blocker>,
        steps: Vec<DockerStep>,
    },
    Blocked(Vec<Blocker>),
}

pub(super) fn verdict(document: &ProbeDocument, storage: &StoragePreparation) -> Verdict {
    let mut blockers = document.assessment.blockers.clone();
    if let (StoragePreparation::Zfs { device: None }, ZfsEligibility::Ineligible { reason }) =
        (storage, &document.assessment.zfs)
    {
        blockers.push(reason.clone());
    }
    if blockers.is_empty() {
        return Verdict::Clear;
    }
    let replaceable = [
        BlockerCode::DockerTooOld,
        BlockerCode::BuildxTooOld,
        BlockerCode::DockerContainerdStoreOff,
    ];
    match &document.assessment.docker_fix {
        Some(steps)
            if blockers
                .iter()
                .all(|blocker| replaceable.contains(&blocker.code)) =>
        {
            Verdict::Fixable {
                blockers,
                steps: steps.clone(),
            }
        }
        Some(_) | None => Verdict::Blocked(blockers),
    }
}

pub(super) fn settle(
    document: &ProbeDocument,
    storage: &StoragePreparation,
    consent: &DockerConsent,
) -> Result<bool, ProvisionError> {
    let facts = &document.facts;
    let (blockers, steps) = match verdict(document, storage) {
        Verdict::Clear => return Ok(consent.given),
        Verdict::Blocked(blockers) => {
            return Err(ProvisionError::Blocked(Box::new(Refusal::new(
                blockers, facts, None,
            ))));
        }
        Verdict::Fixable { blockers, steps } => (blockers, steps),
    };
    let happens = what_happens(&steps, &facts.docker);
    if consent.given {
        crate::ui::note(happens);
        return Ok(true);
    }
    let refusal = Refusal::new(blockers, facts, Some((consent.rerun.clone(), &steps)));
    if crate::ui::unasked().is_some() {
        return Err(ProvisionError::Blocked(Box::new(refusal)));
    }
    crate::ui::note(refusal.short(false));
    crate::ui::note(happens);
    let question = if steps
        .iter()
        .any(|step| matches!(step, DockerStep::Replace { .. }))
    {
        "Replace Docker now?"
    } else {
        "Change Docker now?"
    };
    crate::ui::confirm(
        question,
        |_| ProvisionError::Blocked(Box::new(refusal.clone())),
        "Nothing was changed.",
    )?;
    Ok(true)
}

/// Why Ployz won't install on a host: short for people, and every blocker's full message as the
/// detail below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub headline: String,
    pub blockers: Vec<ShownBlocker>,
    /// This command line again with `--replace-docker`, when that clears every blocker.
    pub fix: Option<String>,
    pub fix_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShownBlocker {
    #[serde(flatten)]
    pub blocker: Blocker,
    pub summary: String,
}

impl Refusal {
    fn new(
        blockers: Vec<Blocker>,
        facts: &HostFacts,
        fix: Option<(String, &[DockerStep])>,
    ) -> Self {
        let headline = headline(&blockers);
        let (fix, fix_note) = match fix {
            Some((rerun, steps)) => (Some(rerun), Some(fix_note(steps, facts))),
            None => (None, None),
        };
        Self {
            headline,
            blockers: blockers
                .into_iter()
                .map(|blocker| ShownBlocker {
                    summary: summary(&blocker, facts),
                    blocker,
                })
                .collect(),
            fix,
            fix_note,
        }
    }

    /// The headline and one line per blocker, and the fix with what it does when `with_fix`.
    #[must_use]
    pub fn short(&self, with_fix: bool) -> String {
        let mut lines = vec![self.headline.clone()];
        lines.extend(
            self.blockers
                .iter()
                .map(|shown| format!("  {}", shown.summary)),
        );
        if let (true, Some(fix)) = (with_fix, &self.fix) {
            lines.push(format!("Fix: {fix}"));
            if let Some(note) = &self.fix_note {
                lines.push(format!("  {note}"));
            }
        }
        lines.join("\n")
    }

    #[must_use]
    pub fn details(&self) -> String {
        let blockers: Vec<Blocker> = self
            .blockers
            .iter()
            .map(|shown| shown.blocker.clone())
            .collect();
        ployz_host::listing(&blockers)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}\n\n{}", self.short(true), self.details())
    }
}

fn headline(blockers: &[Blocker]) -> String {
    let kind = |code: &BlockerCode| match code {
        BlockerCode::DockerTooOld
        | BlockerCode::BuildxTooOld
        | BlockerCode::DockerContainerdStoreOff => "Docker on this server is too old",
        BlockerCode::DockerStopped => "Docker on this server isn't running",
        BlockerCode::DockerUnreadable | BlockerCode::DockerLiveRestoreOff => {
            "Ployz can't use the Docker on this server"
        }
        BlockerCode::DiskTooSmall => "This server's disk is too small",
        BlockerCode::NoSystemd => "This server doesn't run systemd",
        BlockerCode::CgroupV1 => "This server uses cgroup v1",
        BlockerCode::UnsupportedOs => "Ployz doesn't support this server's OS",
        BlockerCode::SecureBoot
        | BlockerCode::SecureBootUnknown
        | BlockerCode::OpenVz
        | BlockerCode::UnprivilegedLxc
        | BlockerCode::LxcPrivilegeUnknown
        | BlockerCode::RootReserve
        | BlockerCode::DeviceNotEmpty => "ZFS can't run on this server",
        BlockerCode::Unknown(_) => "Ployz can't install on this server yet",
    };
    let mut kinds = blockers.iter().map(|blocker| kind(&blocker.code));
    let first = kinds
        .next()
        .unwrap_or("Ployz can't install on this server yet");
    if kinds.all(|other| other == first) {
        first.to_owned()
    } else {
        "Ployz can't install on this server yet".to_owned()
    }
}

/// One short line for `blocker`: what's wrong, with versions as major.minor.
fn summary(blocker: &Blocker, facts: &HostFacts) -> String {
    let (version, buildx) = match &facts.docker {
        DockerFacts::Present {
            version, buildx, ..
        } => (Some(version.as_str()), buildx.as_deref()),
        DockerFacts::Absent | DockerFacts::Stopped | DockerFacts::SocketActivated => (None, None),
    };
    let (buildx_major, buildx_minor) = ployz_build::MINIMUM_BUILDX;
    match &blocker.code {
        BlockerCode::DockerTooOld => format!(
            "Docker {} (needs {}+)",
            major_minor(version.unwrap_or_default()),
            ployz_build::MINIMUM_DOCKER_RELEASE
        ),
        BlockerCode::BuildxTooOld => format!(
            "Buildx {} (needs {buildx_major}.{buildx_minor}+)",
            major_minor(buildx.unwrap_or_default())
        ),
        BlockerCode::DockerContainerdStoreOff => "containerd image store off".to_owned(),
        BlockerCode::DockerStopped => "Docker isn't running".to_owned(),
        BlockerCode::DockerUnreadable => "Docker didn't answer".to_owned(),
        BlockerCode::DockerLiveRestoreOff => "Live restore off".to_owned(),
        BlockerCode::DiskTooSmall => format!(
            "Disk {:.1} GiB (needs 7+)",
            facts.root_filesystem.size_bytes as f64 / f64::from(1u32 << 30)
        ),
        BlockerCode::NoSystemd => "No systemd".to_owned(),
        BlockerCode::CgroupV1 => "cgroup v1 (needs v2)".to_owned(),
        BlockerCode::UnsupportedOs => match &facts.os.version_id {
            Some(version) => format!("{} {version} isn't supported", facts.os.name),
            None => format!("{} isn't supported", facts.os.name),
        },
        BlockerCode::SecureBoot => "Secure Boot is on".to_owned(),
        BlockerCode::SecureBootUnknown => "Secure Boot state unknown".to_owned(),
        BlockerCode::OpenVz => "OpenVZ container".to_owned(),
        BlockerCode::UnprivilegedLxc => "Unprivileged LXC container".to_owned(),
        BlockerCode::LxcPrivilegeUnknown => "LXC container, privilege unknown".to_owned(),
        BlockerCode::RootReserve => "Not enough free space on the main disk".to_owned(),
        BlockerCode::DeviceNotEmpty => "The disk for ZFS isn't empty".to_owned(),
        BlockerCode::Unknown(_) => blocker
            .message
            .split(['.', ':', ';'])
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

/// `26.1` of `26.1.5+dfsg1`, and of `v0.13.1`.
fn major_minor(version: &str) -> String {
    let mut parts = version
        .trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty());
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => version.to_owned(),
    }
}

/// The one-line consequence of `steps`, naming the distribution whose packages go.
fn fix_note(steps: &[DockerStep], facts: &HostFacts) -> String {
    let distro = match facts.os.id.as_str() {
        "debian" => "Debian's".to_owned(),
        "ubuntu" => "Ubuntu's".to_owned(),
        "amzn" => "Amazon Linux's".to_owned(),
        _ => format!("{}'s", facts.os.name),
    };
    let said: Vec<String> = steps
        .iter()
        .map(|step| match step {
            DockerStep::Replace { remove, .. } if remove.is_empty() => {
                "Upgrades Docker from Docker's own packages".to_owned()
            }
            DockerStep::Replace { .. } => {
                format!("Replaces {distro} Docker packages with Docker's own")
            }
            DockerStep::SwapBuildx { remove } if remove.is_empty() => {
                "Upgrades Docker's Buildx".to_owned()
            }
            DockerStep::SwapBuildx { .. } => format!("Replaces {distro} Buildx with Docker's"),
            DockerStep::TurnOnImageStore => {
                "Turns on the containerd image store and restarts Docker".to_owned()
            }
        })
        .collect();
    match said.split_first() {
        Some((first, rest)) => std::iter::once(first.clone())
            .chain(rest.iter().map(|next| {
                let mut chars = next.chars();
                chars
                    .next()
                    .map(|c| c.to_lowercase().chain(chars).collect())
                    .unwrap_or_default()
            }))
            .collect::<Vec<String>>()
            .join(", and "),
        None => String::new(),
    }
}

pub(super) fn what_happens(steps: &[DockerStep], docker: &DockerFacts) -> String {
    let mut said = Vec::new();
    let mut restarts = false;
    for step in steps {
        match step {
            DockerStep::Replace { remove, .. } if remove.is_empty() => {
                said.push("Ployz upgrades Docker from Docker's own packages.".to_owned());
                restarts = true;
            }
            DockerStep::Replace { remove, takes } => {
                said.push(format!(
                    "Ployz removes {} and installs Docker's own packages.",
                    remove.join(", ")
                ));
                if !takes.is_empty() {
                    let need = if takes.len() == 1 { "needs" } else { "need" };
                    said.push(format!(
                        "This also removes {}, which {need} them.",
                        takes.join(", ")
                    ));
                }
                restarts = true;
            }
            DockerStep::SwapBuildx { remove } if remove.is_empty() => {
                said.push("Ployz upgrades Docker's docker-buildx-plugin.".to_owned());
            }
            DockerStep::SwapBuildx { remove } => said.push(format!(
                "Ployz swaps {} for Docker's docker-buildx-plugin.",
                remove.join(", ")
            )),
            DockerStep::TurnOnImageStore => {
                said.push("Ployz turns on Docker's containerd image store.".to_owned());
                restarts = true;
            }
        }
    }
    let (running, images, store_off) = match docker {
        DockerFacts::Present {
            running_containers,
            images,
            containerd_store,
            ..
        } => (
            running_containers.unwrap_or(0),
            images.unwrap_or(0),
            *containerd_store != Some(true),
        ),
        DockerFacts::Absent | DockerFacts::Stopped | DockerFacts::SocketActivated => (0, 0, false),
    };
    let plural = |count: u32, noun: &str| match count {
        1 => format!("1 {noun}"),
        many => format!("{many} {noun}s"),
    };
    said.push(match (restarts, running) {
        (false, _) => "Nothing restarts.".to_owned(),
        (true, 0) => "Docker restarts.".to_owned(),
        (true, running) if store_off => format!(
            "Docker restarts and stops the {}.",
            plural(running, "running container")
        ),
        (true, running) => format!(
            "Docker restarts and stops the {}; those with a restart policy start again.",
            plural(running, "running container")
        ),
    });
    if restarts && store_off && (running > 0 || images > 0) {
        said.push(format!(
            "The {} and every container made before stay on disk but are hidden while the containerd image store is on.",
            plural(images, "image")
        ));
    }
    said.push("Volumes stay.".to_owned());
    said.join(" ")
}

#[cfg(test)]
#[path = "preflight_tests.rs"]
mod tests;
