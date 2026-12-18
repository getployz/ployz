//! Which platforms a Deploy's Railpack Builds must produce, read from the
//! Machines each Service may be placed on.

use std::collections::BTreeSet;

use ployz_core::{
    DeployIntent, Machine, MachineObservation, RequestedServiceSpec, ServicePlacementEligibility,
    config::BuildMethod,
};

use super::{CapturedBuild, Error, invalid};

impl CapturedBuild {
    /// Fix each Railpack target's platforms to what the Machines its Service
    /// may be placed on run natively, from read-only observations. A Dockerfile
    /// Build keeps its native platform; Deploy's coverage check refuses a
    /// mismatch before any change.
    ///
    /// # Errors
    /// Names a Machine the Service may land on that Railpack cannot build for.
    pub fn cover_machines(
        &mut self,
        intent: &DeployIntent,
        machines: &[MachineObservation],
    ) -> Result<(), Error> {
        let applied = intent.applied_names();
        let image_runners = &self.image_runners;
        for captured in self
            .targets
            .iter_mut()
            .filter(|captured| captured.build_method == BuildMethod::Railpack)
        {
            let mut required = BTreeSet::new();
            for spec in intent.target.iter().filter(|spec| {
                applied.contains(&spec.name)
                    && (spec.name == captured.name
                        || image_runners.builder_of(&spec.name) == Some(&captured.name))
            }) {
                required.extend(machine_platforms(spec, &intent.namespace, machines)?);
            }
            // With no visible placement, the coverage check after the Build decides.
            if !required.is_empty() {
                captured.target.platforms = required.into_iter().collect();
            }
        }
        Ok(())
    }
}

/// The platforms the Machines the Deploy's Services may be placed on run
/// natively, whatever their Build Method: what a Builder outside the Cluster
/// must produce for them.
///
/// # Errors
/// Names a Machine whose architecture neither build platform runs.
pub fn placement_platforms(
    intent: &DeployIntent,
    machines: &[MachineObservation],
) -> Result<BTreeSet<String>, Error> {
    let mut required = BTreeSet::new();
    for spec in &intent.target {
        required.extend(machine_platforms(spec, &intent.namespace, machines)?);
    }
    Ok(required)
}

/// Railpack platforms the Machines a Service may be placed on run natively.
///
/// # Errors
/// Names a Machine the Service may land on that no Railpack platform runs:
/// no rerun can cover it, so the Build is refused before compilation.
fn machine_platforms(
    spec: &RequestedServiceSpec,
    namespace: &ployz_core::Namespace,
    machines: &[MachineObservation],
) -> Result<BTreeSet<String>, Error> {
    let mut required = BTreeSet::new();
    for machine in placeable(spec, namespace, machines) {
        let Machine {
            name, id, runtime, ..
        } = &machine.machine;
        let architecture = &runtime.architecture;
        let Some(platform) = crate::railpack::PLATFORMS
            .iter()
            .find(|platform| platform_compatible(platform, architecture))
        else {
            return Err(invalid(format!(
                "service '{}' may run on {name} ({id}), which reports architecture {architecture:?}; Railpack builds only {}",
                spec.name,
                crate::railpack::PLATFORMS.join(" and ")
            )));
        };
        required.insert((*platform).to_owned());
    }
    Ok(required)
}

/// Responding Machines the Service may be placed on, excluding known ineligibility.
pub fn placeable<'observed>(
    spec: &'observed RequestedServiceSpec,
    namespace: &'observed ployz_core::Namespace,
    machines: &'observed [MachineObservation],
) -> impl Iterator<Item = &'observed MachineObservation> {
    machines.iter().filter(|machine| {
        machine.invites_rpc()
            && !matches!(
                ployz_core::requested_placement_eligibility(
                    spec,
                    namespace,
                    &machine.machine,
                    machine.storage.as_ref()
                ),
                ServicePlacementEligibility::Ineligible(_)
            )
    })
}

/// Compare completed image platforms against the destination's reported architecture.
#[must_use]
pub fn platform_compatible(platform: &str, architecture: &str) -> bool {
    let (architecture, arm_generation) = match architecture {
        "x86_64" => ("amd64", None),
        "x86" | "i386" | "i486" | "i586" | "i686" => ("386", None),
        "aarch64" => ("arm64", None),
        "armv5l" => ("arm", Some(5)),
        "armv6l" => ("arm", Some(6)),
        "armv7l" => ("arm", Some(7)),
        "armv8l" => ("arm", Some(8)),
        "powerpc" => ("ppc", None),
        "powerpc64" => ("ppc64", None),
        "mipsel" => ("mipsle", None),
        "mips64el" => ("mips64le", None),
        "loongarch64" => ("loong64", None),
        other => (other, None),
    };
    let Some(platform) = platform.strip_prefix("linux/") else {
        return false;
    };
    let (image_architecture, variant) = platform
        .split_once('/')
        .map_or((platform, None), |(architecture, variant)| {
            (architecture, Some(variant))
        });
    if image_architecture != architecture {
        return false;
    }
    match (architecture, variant) {
        (_, None) | ("amd64", Some("v1")) | ("arm64", Some("v8")) => true,
        ("arm", Some(variant)) => variant
            .strip_prefix('v')
            .and_then(|value| value.parse::<u8>().ok())
            .is_some_and(|generation| (5..=arm_generation.unwrap_or(8)).contains(&generation)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{
        MachineId, MachineName, MachineStorageObservation, MembershipObservation,
        WireGuardPublicKey,
    };

    fn observed(
        seed: u8,
        architecture: &str,
        membership: MembershipObservation,
    ) -> MachineObservation {
        MachineObservation::new(
            Machine {
                id: MachineId::parse(char::from(b'a' + seed).to_string().repeat(32)).unwrap(),
                name: MachineName::parse(format!("machine-{seed}")).unwrap(),
                subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
                public_key: WireGuardPublicKey([seed; 32]),
                waypost_key: ployz_core::WaypostPublicKey([8; 32]),
                public_ip: None,
                advertised_endpoints: Vec::new(),
                labels: Default::default(),
                accepts_services: true,
                accepts_builds: true,
                accepts_ingress: true,
                runtime: ployz_core::MachineRuntime {
                    architecture: architecture.into(),
                    ..Default::default()
                },
                join_approval: None,
                build_concurrency: None,
            },
            membership,
        )
    }

    #[test]
    fn placement_platforms_are_what_the_services_machines_run() {
        let machines = [
            observed(1, "x86_64", MembershipObservation::Up),
            observed(2, "aarch64", MembershipObservation::Up),
            observed(3, "aarch64", MembershipObservation::Down),
        ];
        let mut pinned = super::super::test_support::intent(&["pinned"]);
        pinned.target.get_mut(0).unwrap().placement.constraints =
            [ployz_core::PlacementConstraint::parse(format!(
                "node.id=={}",
                machines[0].machine.id
            ))
            .unwrap()]
            .into();
        assert_eq!(
            placement_platforms(&pinned, &machines).unwrap(),
            BTreeSet::from(["linux/amd64".to_owned()])
        );
        let anywhere = super::super::test_support::intent(&["anywhere"]);
        assert_eq!(
            placement_platforms(&anywhere, &machines).unwrap(),
            BTreeSet::from(["linux/amd64".to_owned(), "linux/arm64".to_owned()])
        );
        let unbuildable = [observed(4, "riscv64", MembershipObservation::Up)];
        let error = placement_platforms(&anywhere, &unbuildable)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("machine-4") && error.contains("riscv64"),
            "{error}"
        );
    }

    #[test]
    fn a_down_machine_derives_no_platform() {
        let machines = [
            observed(1, "x86_64", MembershipObservation::Up),
            observed(2, "aarch64", MembershipObservation::Down),
            observed(3, "riscv64", MembershipObservation::Down),
        ];
        let anywhere = super::super::test_support::intent(&["anywhere"]);
        assert_eq!(
            placement_platforms(&anywhere, &machines).unwrap(),
            BTreeSet::from(["linux/amd64".to_owned()])
        );
    }

    #[test]
    fn placement_machines_fix_railpack_platforms() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        let machines = [
            observed(1, "x86_64", MembershipObservation::Up),
            observed(2, "aarch64", MembershipObservation::Suspect),
            observed(3, "aarch64", MembershipObservation::Down),
        ];
        let mut intent = super::super::test_support::intent(&["pinned", "anywhere", "file"]);
        let pinned = intent.target.get_mut(0).unwrap();
        pinned.placement.constraints = [ployz_core::PlacementConstraint::parse(format!(
            "node.id=={}",
            machines[0].machine.id
        ))
        .unwrap()]
        .into();
        let railpack = || super::super::BuildSpec {
            context: root.path().to_owned(),
            recipe: super::super::Recipe::Railpack { command: None },
        };
        let specs = [
            ("pinned", railpack()),
            ("anywhere", railpack()),
            (
                "file",
                super::super::BuildSpec {
                    context: root.path().to_owned(),
                    recipe: super::super::Recipe::Dockerfile(root.path().join("Dockerfile")),
                },
            ),
        ]
        .map(|(name, spec)| (ployz_core::ServiceName::parse(name).unwrap(), spec));
        let mut captured = super::super::capture(&intent, specs.into(), None).unwrap();
        let platforms = |captured: &CapturedBuild, name: &str| {
            captured
                .targets()
                .find(|target| target.name == name)
                .unwrap()
                .platforms
                .clone()
        };
        assert!(captured.targets().all(crate::Target::is_native));
        captured.cover_machines(&intent, &machines).unwrap();
        assert_eq!(platforms(&captured, "pinned"), ["linux/amd64"]);
        assert_eq!(
            platforms(&captured, "anywhere"),
            ["linux/amd64", "linux/arm64"]
        );
        assert!(
            captured
                .targets()
                .find(|target| target.name == "file")
                .unwrap()
                .is_native()
        );
        for captured in &captured.targets {
            crate::remote::validate_capture(
                captured.inputs.root(),
                &crate::remote::Definition {
                    targets: vec![captured.target.clone()],
                    retained_tags: vec![captured.retained_tag.clone()],
                    image_contexts: Default::default(),
                    output: crate::Output::Load,
                    no_cache: false,
                    pull: false,
                },
                crate::remote::SealedFiles::Opened,
            )
            .unwrap();
        }
        // Without visible placements, earlier platforms stay for the coverage check.
        captured.cover_machines(&intent, &[]).unwrap();
        assert_eq!(
            platforms(&captured, "anywhere"),
            ["linux/amd64", "linux/arm64"]
        );

        let mut storage = machines.clone();
        storage[0].storage = Some(MachineStorageObservation::Ready);
        storage[1].storage = Some(MachineStorageObservation::Stateless);
        let mut volume_intent = intent.clone();
        let anywhere = volume_intent.target.get_mut(1).unwrap();
        anywhere.set_volume_graph(
            ployz_core::ServiceVolumeGraph::parse(
                vec![serde_json::from_value(serde_json::json!({
                    "reference": "data",
                    "source": {"kind": "provisioned", "name": "data", "maximum_bytes": 1_073_741_824}
                }))
                .unwrap()],
                vec![serde_json::from_value(serde_json::json!({"volume": "data", "target": "/data"})).unwrap()],
            )
            .unwrap(),
        )
        .unwrap();
        captured.cover_machines(&volume_intent, &storage).unwrap();
        assert_eq!(platforms(&captured, "anywhere"), ["linux/amd64"]);
        storage[1].storage = None;
        captured.cover_machines(&volume_intent, &storage).unwrap();
        assert_eq!(
            platforms(&captured, "anywhere"),
            ["linux/amd64", "linux/arm64"]
        );

        // A possible placement Railpack cannot build for is refused before
        // compilation: no rerun could cover it.
        let mut unbuildable = [
            machines[0].clone(),
            observed(4, "riscv64", MembershipObservation::Up),
        ];
        let error = captured
            .cover_machines(&intent, &unbuildable)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("machine-4") && error.contains("riscv64"),
            "{error}"
        );
        unbuildable[1].machine.accepts_services = false;
        captured.cover_machines(&intent, &unbuildable).unwrap();
    }

    #[test]
    fn platform_compatibility_preserves_known_arm_generations() {
        for (platform, architecture, compatible) in [
            ("linux/arm/v7", "armv6l", false),
            ("linux/arm/v7", "armv7l", true),
            ("linux/arm/v6", "armv7l", true),
            ("linux/arm/v7", "arm", true),
            ("linux/arm/v7/extra", "armv7l", false),
            ("linux/arm64/v8", "aarch64", true),
            ("linux/amd64/v3", "x86_64", false),
            ("linux/386", "i686", true),
            ("linux/ppc64le", "powerpc64", false),
            ("linux/ppc64le", "ppc64le", true),
            ("linux/mips64le", "mips64el", true),
            ("linux/loong64", "loongarch64", true),
        ] {
            assert_eq!(
                super::platform_compatible(platform, architecture),
                compatible,
                "{platform} on {architecture}"
            );
        }
    }
}
