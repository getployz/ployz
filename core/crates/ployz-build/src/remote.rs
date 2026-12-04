//! One-shot Build messages carried by the authenticated Ployz stream.
//! No BuildKit endpoint, host paths, or execution policy crosses this boundary.

use crate::{BuiltImage, Output, Progress, Stage, Target};
use ployz_core::{MachineId, OpaquePayload};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use crate::received_recipe::{SealedFiles, validate_capture, validate_remote_context};
pub use crate::upload::{AdmittedUpload, Upload, upload};

/// Whether a completed image reports a well-formed Linux platform. Worker
/// capability checks, rather than a fixed architecture list, determine support.
#[must_use]
pub fn linux_platform(platform: &str) -> bool {
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    let mut parts = platform.split('/');
    parts.next() == Some("linux")
        && parts.next().is_some_and(valid)
        && parts.next().is_none_or(valid)
        && parts.next().is_none()
}
/// Invalid or unavailable captured input at the transport trust boundary.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct InputError(String);
impl From<String> for InputError {
    fn from(message: String) -> Self {
        Self(message)
    }
}
impl From<&str> for InputError {
    fn from(message: &str) -> Self {
        Self(message.into())
    }
}

/// Largest JSON envelope accepted by the Build protocol.
pub const FRAME_LIMIT: usize = 256 * 1024;
/// Source bytes per bounded upload frame.
pub const CHUNK_SIZE: usize = 32 * 1024;

/// Captured recipe targets and explicit execution options.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    /// Command-generated temporary tags, retained until the response stream closes.
    #[serde(default)]
    pub retained_tags: Vec<String>,
    /// Completed Service contexts, bound to immutable content and serving endpoints.
    #[serde(default)]
    pub image_contexts: std::collections::BTreeMap<String, crate::ImageContext>,
    pub targets: Vec<Target>,
    pub output: Output,
    pub no_cache: bool,
    /// Request upstream base-image refresh.
    pub pull: bool,
}

/// Captured filesystem entry kind; special files are unsupported.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Kind {
    Directory,
    File { size: u64 },
    Link { target: Vec<u8> },
}

/// Ordered client messages for one connection-scoped attempt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Input {
    /// Verify every command target before selecting this worker; no source follows.
    Check(Vec<Target>),
    Start(Definition),
    Entry {
        path: Vec<u8>,
        kind: Kind,
        mode: u32,
    },
    Data(Vec<u8>),
    Finish,
    Cancel,
    /// Build a Git Service from a commit the Server fetches from GitHub and captures
    /// itself; no Entry or Data follows, only a Cancel.
    Source(Box<SourceBuild>),
}

/// What a Server needs to build one Git Service from a commit it fetches itself. Only
/// `authority` is a person's word: the Server checks the deployment it captures against
/// it, and builds nothing it doesn't approve.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBuild {
    pub namespace: ployz_core::Namespace,
    pub service: ployz_core::ServiceName,
    pub authority: SourceAuthority,
    /// The frozen deployment the Store's runner prepares from.
    pub deployment: serde_json::Value,
    /// Platforms the image must carry. Empty builds the Server's own.
    pub platforms: Vec<String>,
    /// A token that may read the repository. `None` reads a public repository.
    pub reader: Option<ployz_core::GithubToken>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SourceAuthority {
    Signed {
        source: ployz_core::authority::SignedSource,
        versions: Vec<ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>>,
    },
    /// The automatic deploy rule, which approves the head of its branch.
    Rule {
        rule: Box<ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>>,
        pinned: ployz_core::authority::CommitSha,
    },
    /// A preview rule, which approves the head of `branch` of its repository, or a commit
    /// a person approved for one preview.
    Preview {
        rule: Box<ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>>,
        pinned: ployz_core::authority::CommitSha,
        branch: String,
        authority: ployz_core::authority::CommitAuthority,
    },
}

/// A rule build's terms: the signed rule, the commit, the branch whose head it must be
/// under a preview rule, and the authority it builds under.
pub struct RuleBuildTerms<'a> {
    pub rule: &'a ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>,
    pub pinned: ployz_core::authority::CommitSha,
    pub branch: Option<&'a str>,
    pub authority: ployz_core::authority::CommitAuthority,
}

impl SourceAuthority {
    /// The terms of a build under a rule; none for a signed source.
    #[must_use]
    pub fn ruled(&self) -> Option<RuleBuildTerms<'_>> {
        match self {
            Self::Signed { .. } => None,
            Self::Rule { rule, pinned } => Some(RuleBuildTerms {
                rule,
                pinned: *pinned,
                branch: None,
                authority: ployz_core::authority::CommitAuthority::Head,
            }),
            Self::Preview {
                rule,
                pinned,
                branch,
                authority,
            } => Some(RuleBuildTerms {
                rule,
                pinned: *pinned,
                branch: Some(branch),
                authority: authority.clone(),
            }),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuleBuilt {
    pub claim: ployz_core::authority::BuildClaim,
    pub verified: ployz_core::authority::VerifiedBuild,
}

/// Admission, observed progress, or the terminal host report.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    Admitted {
        machine_id: MachineId,
        active_timeout: std::time::Duration,
    },
    Progress(Progress),
    Finished(Outcome),
}

/// Terminal evidence, including known work when execution fails.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    /// Worker and host capabilities were checked, without validating or executing a recipe.
    CapabilitiesChecked {
        machine_id: MachineId,
    },
    Images {
        machine_id: MachineId,
        images: Vec<BuiltImage>,
    },
    /// The image a source Build made, and the Server's answer that binds it to the
    /// source.
    Source {
        machine_id: MachineId,
        image: BuiltImage,
        built: Box<ployz_core::authority::SourceBuilt>,
    },
    RuleBuilt {
        machine_id: MachineId,
        image: BuiltImage,
        built: Box<RuleBuilt>,
    },
    Validated {
        machine_id: MachineId,
    },
    Published {
        machine_id: MachineId,
    },
    Failed {
        stage: Stage,
        message: String,
        work: crate::WorkEvidence,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocker: Option<BuildBlocker>,
    },
    Unknown {
        stage: Stage,
        message: String,
        work: crate::WorkEvidence,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocker: Option<BuildBlocker>,
    },
}

/// Shown to anyone, so never Docker's own words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildBlocker {
    Quarantined,
    Busy,
    DockerUnavailable,
    ContainerdStore,
    CgroupV2,
    Platform,
}

impl BuildBlocker {
    /// Why, and what to do, after `Server NAME (ID): `.
    #[must_use]
    pub const fn public(self) -> &'static str {
        match self {
            Self::Quarantined => {
                "an earlier build left its builder unrecovered. Check Docker is running on it, then run ployz server build-cache-clear there"
            }
            Self::Busy => "it's busy with another build. Deploy again once that finishes",
            Self::DockerUnavailable => "Docker isn't answering. Check Docker is running on it",
            Self::ContainerdStore => {
                "Docker doesn't use the containerd image store. Turn it on, then deploy again"
            }
            Self::CgroupV2 => {
                "it doesn't run cgroup v2, which builds need. Turn it on, or build on another server"
            }
            Self::Platform => {
                "it can't build for this service's platform. Build on a server that can"
            }
        }
    }
}

/// Enforce the message limit on both sides, before deserialization allocates
/// strings or entry lists. Tonic also bounds each outer protobuf envelope.
/// # Errors
/// Rejects oversized or malformed frames.
pub fn decode<T: DeserializeOwned>(payload: &OpaquePayload) -> Result<T, InputError> {
    if payload.json.len() > FRAME_LIMIT {
        return Err("Build frame exceeds its size limit".into());
    }
    serde_json::from_slice(&payload.json).map_err(|_| "invalid Build frame".into())
}

/// Serialize one bounded Build message.
/// # Errors
/// Rejects serialization failures and oversized frames.
pub fn encode<T: Serialize>(value: &T) -> Result<OpaquePayload, InputError> {
    let bytes = serde_json::to_vec(value).map_err(|_| "cannot encode Build frame")?;
    if bytes.len() > FRAME_LIMIT {
        return Err("Build frame exceeds its size limit".into());
    }
    Ok(OpaquePayload::new(bytes))
}

impl Outcome {
    #[must_use]
    pub const fn blocker(&self) -> Option<BuildBlocker> {
        match self {
            Self::Failed { blocker, .. } | Self::Unknown { blocker, .. } => *blocker,
            Self::CapabilitiesChecked { .. }
            | Self::Images { .. }
            | Self::Source { .. }
            | Self::RuleBuilt { .. }
            | Self::Validated { .. }
            | Self::Published { .. } => None,
        }
    }

    /// Attach observed work without changing the terminal diagnosis.
    #[must_use]
    pub fn with_work(mut self, evidence: crate::WorkEvidence) -> Self {
        match &mut self {
            Self::Failed { work, .. } | Self::Unknown { work, .. } => *work = evidence,
            Self::CapabilitiesChecked { .. }
            | Self::Images { .. }
            | Self::Source { .. }
            | Self::RuleBuilt { .. }
            | Self::Validated { .. }
            | Self::Published { .. } => {}
        }
        self
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn linux_platform_validation_keeps_worker_architectures_and_rejects_malformed_values() {
        for value in ["linux/amd64", "linux/386", "linux/arm/v7", "linux/ppc64le"] {
            assert!(super::linux_platform(value), "{value}");
        }
        for value in [
            "windows/amd64",
            "linux//v7",
            "linux/arm/",
            "linux/arm/v7/extra",
        ] {
            assert!(!super::linux_platform(value), "{value}");
        }
    }

    #[test]
    fn requests_cannot_supply_execution_host_policy() {
        for setting in [
            "cpu_cores",
            "memory_bytes",
            "cache_bytes",
            "min_free_bytes",
            "configuration_file",
            "state_directory",
        ] {
            let mut request = serde_json::json!({"targets": [], "output": "Load", "no_cache": false, "pull": false});
            request
                .as_object_mut()
                .unwrap()
                .insert(setting.into(), serde_json::json!(999999));
            assert!(
                serde_json::from_value::<super::Definition>(request).is_err(),
                "{setting}"
            );
        }
    }

    #[test]
    fn oversized_messages_are_rejected_before_sending() {
        assert!(super::encode(&"x".repeat(super::FRAME_LIMIT)).is_err());
    }
}
