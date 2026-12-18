use ployz_core::Hint;
use ployz_core::probe_document::{
    CgroupVersion, DockerOrigin, Filesystem, HostFacts, OsRelease, PackageSystem, Virtualization,
};

use super::*;
use crate::coded::Coded;

fn document(docker: DockerFacts) -> ProbeDocument {
    let facts = HostFacts {
        os: OsRelease {
            id: "debian".into(),
            name: "Debian".into(),
            version_id: Some("13".into()),
        },
        kernel: "6.12.0".into(),
        arch: "x86_64".into(),
        virt: Virtualization::Vm { kind: "kvm".into() },
        secure_boot: Some(false),
        cgroup: Some(CgroupVersion::V2),
        systemd: true,
        cpu_count: Some(2),
        memory_total_bytes: Some(4 << 30),
        root_filesystem: Filesystem {
            size_bytes: 40 << 30,
            available_bytes: 30 << 30,
        },
        disks: Some(Vec::new()),
        docker,
        zpool_present: Some(false),
        unread: Vec::new(),
    };
    let assessment = ployz_host::assess(&facts);
    ProbeDocument { facts, assessment }
}

fn debian_docker() -> DockerFacts {
    DockerFacts::Present {
        version: "26.1.5+dfsg1".into(),
        api: "1.45".into(),
        buildx: Some("0.13.1+ds1".into()),
        containerd_store: Some(false),
        live_restore: Some(false),
        error: None,
        origin: Some(DockerOrigin::Package {
            system: PackageSystem::Deb,
            distro: vec![
                "docker.io".into(),
                "docker-cli".into(),
                "docker-buildx".into(),
            ],
            takes: Vec::new(),
        }),
        running_containers: Some(2),
        images: Some(7),
    }
}

fn consent(given: bool) -> DockerConsent {
    DockerConsent {
        given,
        rerun: "sudo ployz server add --code abc --replace-docker".into(),
    }
}

/// Without a terminal, a host `--replace-docker` would fix is refused with every problem and the
/// line that fixes them, before anything is downloaded.
#[test]
fn without_a_terminal_a_fixable_host_is_refused_with_the_flagged_line() {
    let error = settle(
        &document(debian_docker()),
        &StoragePreparation::None,
        &consent(false),
    )
    .unwrap_err();
    let ProvisionError::Blocked { blockers, fix } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(blockers.len(), 3);
    assert_eq!(
        fix.as_deref(),
        Some("sudo ployz server add --code abc --replace-docker")
    );
    let failure = crate::failure::Failure::from(error);
    assert!(
        failure
            .to_string()
            .starts_with("Ployz can't install on this Server until 3 problems are fixed:\n1. "),
        "{failure}"
    );
    assert_eq!(
        failure.hints(),
        [Hint::Next(
            "sudo ployz server add --code abc --replace-docker".into()
        )]
    );
}

#[test]
fn the_flag_is_the_consent() {
    assert_eq!(
        settle(
            &document(debian_docker()),
            &StoragePreparation::None,
            &consent(true)
        )
        .unwrap(),
        true
    );
    assert_eq!(
        settle(
            &document(DockerFacts::Absent),
            &StoragePreparation::None,
            &consent(false)
        )
        .unwrap(),
        false
    );
}

/// A problem the flag doesn't fix, such as ZFS this host can't run, takes the fix away: the flag
/// would leave the install refused.
#[test]
fn a_problem_the_flag_cannot_fix_offers_no_flag() {
    let mut unfixable = document(debian_docker());
    unfixable.facts.systemd = false;
    unfixable.assessment = ployz_host::assess(&unfixable.facts);
    let error = settle(&unfixable, &StoragePreparation::None, &consent(false)).unwrap_err();
    assert!(
        matches!(&error, ProvisionError::Blocked { blockers, fix: None } if blockers.len() == 4),
        "{error:?}"
    );
    assert_eq!(error.code(), ployz_core::RpcErrorCode::Unsupported);

    let mut no_zfs = document(debian_docker());
    no_zfs.facts.secure_boot = Some(true);
    no_zfs.assessment = ployz_host::assess(&no_zfs.facts);
    assert!(matches!(
        verdict(&no_zfs, &StoragePreparation::Zfs { device: None }),
        Verdict::Blocked(blockers) if blockers.len() == 4
    ));
    assert!(matches!(
        verdict(&no_zfs, &StoragePreparation::None),
        Verdict::Fixable { .. }
    ));
}

#[test]
fn what_happens_names_the_packages_and_what_restarts() {
    let Verdict::Fixable { steps, .. } =
        verdict(&document(debian_docker()), &StoragePreparation::None)
    else {
        panic!("not fixable");
    };
    assert_eq!(
        what_happens(&steps, &debian_docker()),
        "Ployz removes docker.io, docker-cli, docker-buildx and installs Docker's own packages. \
         Docker restarts and stops the 2 running containers. The 7 images and every container made before stay on disk but are hidden while \
         the containerd image store is on. Volumes stay."
    );
    assert_eq!(
        what_happens(
            &[DockerStep::SwapBuildx {
                remove: vec!["docker-buildx".into()]
            }],
            &debian_docker()
        ),
        "Ployz swaps docker-buildx for Docker's docker-buildx-plugin. Nothing restarts. Volumes stay."
    );
    assert!(
        what_happens(
            &[DockerStep::Replace {
                remove: vec!["docker.io".into(), "runc".into()],
                takes: vec!["podman".into(), "buildah".into()],
            }],
            &debian_docker()
        )
        .starts_with(
            "Ployz removes docker.io, runc and installs Docker's own packages. \
             This also removes podman, buildah, which need them."
        )
    );
}
