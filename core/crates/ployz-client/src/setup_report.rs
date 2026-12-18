//! Best-effort setup report for token enrollment: the Server profile and step times.
//!
//! One POST to `<cloud>/api/enroll/report` once setup succeeds or fails. It never
//! changes what the user sees: one attempt, a short timeout, every error swallowed.
//! `DO_NOT_TRACK` turns it off. Its profile never carries hostnames, IPs, the Server name,
//! labels, Machine ids or secrets. On failure, `error` is the message the user saw; Cloud
//! removes IP addresses from it, but hostnames may remain. A failure that stopped on what the
//! host is lists every `blockers` it found, and `fix` names the flag that clears them all.

use ployz_core::error_chain;
use std::{path::Path, time::Instant};

use ployz_core::probe_document::Blocker;
use ployz_core::{CloudEnrollToken, MachineToken, StorageChoice};
use serde::Serialize;

/// DMI vendor substring, short provider name, and whether the product name is the instance type.
const PROVIDERS: &[(&str, &str, bool)] = &[
    ("hetzner", "hetzner", true),
    ("amazon ec2", "aws", true),
    ("digitalocean", "digitalocean", false),
    ("google", "google", false),
    ("microsoft", "azure", false),
    ("vultr", "vultr", false),
    ("linode", "linode", false),
    ("akamai", "linode", false),
    ("ovh", "ovh", false),
    ("oracle", "oracle", false),
];

/// The steps of token enrollment, in order.
///
/// The names are an analytics contract: renaming one breaks every chart built on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Install or synchronize the daemon.
    Install,
    /// POST the identity until Cloud answers.
    Enroll,
    Storage,
    /// Found or join, through the final callback.
    Join,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kernel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arch: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    virtualization: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    storage: Option<StorageChoice>,
    ployz_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    founder: Option<bool>,
}

#[derive(Serialize)]
struct StepTime {
    name: Step,
    seconds: f64,
}

#[derive(Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Outcome {
    Succeeded,
    Failed {
        failed_step: Step,
        failed_step_seconds: f64,
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        blockers: Option<Vec<Blocker>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fix: Option<Fix>,
    },
}

/// What rerunning the same command with a flag fixes: every blocker listed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Fix {
    ReplaceDocker,
}

/// The failed outcome of `error`, with the blockers it stopped on.
fn failed(step: Step, seconds: f64, error: &(dyn std::error::Error + 'static)) -> Outcome {
    let blocked = std::iter::successors(Some(error), |link| link.source())
        .find_map(|link| link.downcast_ref::<crate::provisioning::ProvisionError>())
        .and_then(crate::provisioning::ProvisionError::blockers);
    Outcome::Failed {
        failed_step: step,
        failed_step_seconds: seconds,
        error: error_chain::row(error),
        blockers: blocked.map(|(blockers, _)| blockers.to_vec()),
        fix: blocked.and_then(|(_, fixable)| fixable.then_some(Fix::ReplaceDocker)),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Body<'report> {
    #[serde(flatten)]
    outcome: Outcome,
    profile: &'report Profile,
    steps: &'report [StepTime],
    total_seconds: f64,
}

/// Times the steps of one token enrollment and collects the Server profile.
pub struct SetupReport {
    started: Instant,
    finished: Vec<StepTime>,
    current: (Step, Instant),
    profile: Profile,
}

impl SetupReport {
    #[must_use]
    pub fn start() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            finished: Vec::new(),
            current: (Step::Install, now),
            profile: Profile {
                ployz_version: env!("CARGO_PKG_VERSION"),
                ..Profile::default()
            },
        }
    }

    /// Finish the running step and start `step`.
    pub fn step(&mut self, step: Step) {
        self.finish();
        self.current = (step, Instant::now());
    }

    fn finish(&mut self) {
        let (name, since) = self.current;
        self.finished.push(StepTime {
            name,
            seconds: since.elapsed().as_secs_f64(),
        });
    }

    /// Read this host's profile. The caller calls it only when this CLI runs on the Server it
    /// enrolls, so a run that dials elsewhere reports no host profile.
    pub fn read_host(&mut self) {
        let dmi = |file: &str| read_trimmed(&Path::new("/sys/class/dmi/id").join(file));
        let (provider, instance_type) =
            provider(dmi("sys_vendor").as_deref(), dmi("product_name").as_deref());
        let os_release = read_trimmed(Path::new("/etc/os-release"))
            .or_else(|| read_trimmed(Path::new("/usr/lib/os-release")))
            .unwrap_or_default();
        let profile = &mut self.profile;
        profile.provider = Some(provider);
        profile.instance_type = instance_type;
        profile.os_id = os_release_value(&os_release, "ID");
        profile.os_version = os_release_value(&os_release, "VERSION_ID");
        profile.kernel = read_trimmed(Path::new("/proc/sys/kernel/osrelease"));
        profile.arch = Some(std::env::consts::ARCH);
        profile.cpu_count = std::thread::available_parallelism().ok().map(usize::from);
        // `systemd-detect-virt` prints `none` and exits 1 on bare metal; keep the answer.
        profile.virtualization = std::process::Command::new("systemd-detect-virt")
            .output()
            .ok()
            .and_then(|output| trimmed(String::from_utf8_lossy(&output.stdout).into_owned()));
    }

    /// Size as the daemon measured it, so it holds for a Server reached over SSH too.
    pub fn sizes_from(&mut self, token: &MachineToken) {
        self.profile.memory_total_bytes = token.memory_total_bytes;
        self.profile.disk_total_bytes = token.disk_total_bytes;
    }

    /// What Cloud answered: the storage to prepare and whether this Server founds.
    pub fn enrolled(&mut self, storage: StorageChoice, founder: bool) {
        self.profile.storage = Some(storage);
        self.profile.founder = Some(founder);
    }

    /// POST the report to `url`, once, and ignore how that goes.
    ///
    /// `error` is what failed the running step; `None` means the final callback succeeded,
    /// which finishes the running step.
    pub async fn send<E: std::error::Error + 'static>(
        mut self,
        url: &str,
        token: &CloudEnrollToken,
        error: Option<&E>,
    ) {
        if do_not_track() {
            return;
        }
        let (step, since) = self.current;
        let outcome = match error {
            None => {
                self.finish();
                Outcome::Succeeded
            }
            Some(error) => failed(step, since.elapsed().as_secs_f64(), error),
        };
        let body = Body {
            outcome,
            profile: &self.profile,
            steps: &self.finished,
            total_seconds: self.started.elapsed().as_secs_f64(),
        };
        let Ok(http) = crate::cloud::http::builder(crate::cloud::http::REPORT_TIMEOUT).build()
        else {
            return;
        };
        let _ = http
            .post(url)
            .bearer_auth(token.as_str())
            .json(&body)
            .send()
            .await;
    }
}

fn do_not_track() -> bool {
    std::env::var_os("DO_NOT_TRACK").is_some_and(|value| !value.is_empty() && value != "0")
}

fn read_trimmed(path: &Path) -> Option<String> {
    trimmed(std::fs::read_to_string(path).ok()?)
}

fn trimmed(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn os_release_value(os_release: &str, key: &str) -> Option<String> {
    os_release.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix('=')?;
        trimmed(value.trim_matches(['"', '\'']).to_owned())
    })
}

/// Provider and instance type from the DMI system vendor and product name.
///
/// A known vendor maps to a short name; an unknown one is reported as is; no DMI is
/// `unknown`. The product name is the instance type only where the provider puts it there.
fn provider(vendor: Option<&str>, product: Option<&str>) -> (String, Option<String>) {
    let Some(vendor) = vendor.and_then(|vendor| trimmed(vendor.to_owned())) else {
        return ("unknown".to_owned(), None);
    };
    let lower = vendor.to_ascii_lowercase();
    let Some(&(_, name, has_instance_type)) = PROVIDERS
        .iter()
        .find(|(needle, _, _)| lower.contains(needle))
    else {
        return (vendor, None);
    };
    let instance_type = product
        .filter(|_| has_instance_type)
        .and_then(|product| trimmed(product.to_owned()));
    (name.to_owned(), instance_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmi_maps_to_provider_and_instance_type() {
        for (vendor, product, expected, instance_type) in [
            (Some("Hetzner"), Some("vServer"), "hetzner", Some("vServer")),
            (
                Some("Amazon EC2"),
                Some("t3.micro"),
                "aws",
                Some("t3.micro"),
            ),
            (Some("DigitalOcean"), Some("Droplet"), "digitalocean", None),
            (
                Some("Google"),
                Some("Google Compute Engine"),
                "google",
                None,
            ),
            (
                Some("Microsoft Corporation"),
                Some("Virtual Machine"),
                "azure",
                None,
            ),
            (Some("Vultr"), Some("VC2"), "vultr", None),
            (Some("Linode"), Some("Compute Instance"), "linode", None),
            (Some("Akamai"), None, "linode", None),
            (Some("OVH SAS"), Some("OpenStack Nova"), "ovh", None),
            (Some("Oracle Corporation"), None, "oracle", None),
            (Some("QEMU"), Some("Standard PC"), "QEMU", None),
            (Some("  "), Some("x"), "unknown", None),
            (None, None, "unknown", None),
            (Some("Amazon EC2"), Some(" "), "aws", None),
        ] {
            assert_eq!(
                provider(vendor, product),
                (expected.to_owned(), instance_type.map(str::to_owned)),
                "{vendor:?} {product:?}"
            );
        }
    }

    /// Cloud's `setupReportSchema` reads these keys: `blockers` with the probe's codes, and
    /// `fix` only when `--replace-docker` clears every one.
    #[test]
    fn a_blocked_failure_reports_every_blocker_and_its_fix() {
        use crate::failure::Failure;
        use crate::provisioning::ProvisionError;
        use ployz_core::probe_document::BlockerCode;

        let blockers = vec![
            Blocker::new(BlockerCode::DockerTooOld, "old"),
            Blocker::new(BlockerCode::BuildxTooOld, "buildx"),
        ];
        let fixable = Failure::from(ProvisionError::Blocked {
            blockers: blockers.clone(),
            fix: Some("ployz server add --replace-docker".into()),
        });
        let body = serde_json::to_value(failed(Step::Install, 1.5, &fixable)).unwrap();
        assert_eq!(body.get("outcome"), Some(&serde_json::json!("failed")));
        assert_eq!(body.get("failedStep"), Some(&serde_json::json!("install")));
        assert_eq!(
            body.get("blockers"),
            Some(&serde_json::json!([
                {"code": "docker_too_old", "message": "old"},
                {"code": "buildx_too_old", "message": "buildx"},
            ]))
        );
        assert_eq!(body.get("fix"), Some(&serde_json::json!("replace_docker")));

        let unfixable = Failure::from(ProvisionError::CleanupAfter {
            primary: Box::new(ProvisionError::Blocked {
                blockers,
                fix: None,
            }),
            causes: None,
            cleanup: Box::new(ProvisionError::NotRoot),
            remove: "rm".into(),
        });
        let body = serde_json::to_value(failed(Step::Install, 1.5, &unfixable)).unwrap();
        assert_eq!(
            body.get("blockers")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
        assert!(body.get("fix").is_none(), "{body}");

        let other = Failure::from(ProvisionError::NotRoot);
        let body = serde_json::to_value(failed(Step::Install, 1.5, &other)).unwrap();
        assert!(
            body.get("blockers").is_none() && body.get("fix").is_none(),
            "{body}"
        );
    }

    #[test]
    fn os_release_reads_quoted_and_bare_values() {
        let os_release = "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(
            os_release_value(os_release, "ID").as_deref(),
            Some("ubuntu")
        );
        assert_eq!(
            os_release_value(os_release, "VERSION_ID").as_deref(),
            Some("24.04")
        );
        assert_eq!(os_release_value(os_release, "BUILD_ID"), None);
    }
}
