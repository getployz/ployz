//! What stops Ployz on the host it installs on, settled before anything is downloaded there.

use ployz_core::StoragePreparation;
use ployz_core::probe_document::{
    Blocker, BlockerCode, DockerFacts, DockerStep, ProbeDocument, ZfsEligibility,
};

use super::ProvisionError;

/// `--replace-docker`: whether it was given, and this command line again with it.
#[derive(Clone, Debug)]
pub struct DockerConsent {
    pub given: bool,
    pub rerun: String,
}

/// What a host's probe stops, and what `--replace-docker` does about it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Clear,
    /// `--replace-docker` clears every blocker with `steps`.
    Fixable {
        blockers: Vec<Blocker>,
        steps: Vec<DockerStep>,
    },
    Blocked(Vec<Blocker>),
}

/// Every blocker in `document` that stops installing with `storage`.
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

/// Whether the installer may replace Docker: refuses a host with blockers, unless
/// `--replace-docker` clears them all and the person agreed, with the flag or at the prompt.
pub(super) fn settle(
    document: &ProbeDocument,
    storage: &StoragePreparation,
    consent: &DockerConsent,
) -> Result<bool, ProvisionError> {
    let (blockers, steps) = match verdict(document, storage) {
        Verdict::Clear => return Ok(consent.given),
        Verdict::Blocked(blockers) => {
            return Err(ProvisionError::Blocked {
                blockers,
                fix: None,
            });
        }
        Verdict::Fixable { blockers, steps } => (blockers, steps),
    };
    let happens = what_happens(&steps, &document.facts.docker);
    if consent.given {
        crate::ui::note(happens);
        return Ok(true);
    }
    let refused = || ProvisionError::Blocked {
        blockers: blockers.clone(),
        fix: Some(consent.rerun.clone()),
    };
    if !crate::ui::can_prompt() {
        return Err(refused());
    }
    crate::ui::note(ProvisionError::blocked_text(&blockers));
    crate::ui::note(happens);
    let question = if steps
        .iter()
        .any(|step| matches!(step, DockerStep::Replace { .. }))
    {
        "Replace Docker now?"
    } else {
        "Change Docker now?"
    };
    crate::ui::confirm(question, |_| refused(), "Nothing was changed.")?;
    Ok(true)
}

/// What `steps` do to Docker and what runs on it, for the person to agree to.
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
