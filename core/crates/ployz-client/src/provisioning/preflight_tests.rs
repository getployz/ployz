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
            takes: Some(Vec::new()),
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

#[test]
fn without_a_terminal_a_fixable_host_is_refused_with_the_flagged_line() {
    let error = settle(
        &document(debian_docker()),
        &StoragePreparation::None,
        &consent(false),
    )
    .unwrap_err();
    let ProvisionError::Blocked(refusal) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        refusal.fix.as_deref(),
        Some("sudo ployz server add --code abc --replace-docker")
    );
    let failure = crate::failure::Failure::from(error);
    let said = failure.to_string();
    let (short, details) = said.split_once("\n\n").unwrap();
    assert_eq!(
        short,
        "Docker on this server is too old\n  \
         Docker 26.1 (needs 29.2+)\n  \
         Buildx 0.13 (needs 0.18+)\n  \
         containerd image store off\n\
         Fix: sudo ployz server add --code abc --replace-docker\n  \
         Replaces Debian's Docker packages with Docker's own"
    );
    assert!(
        details.starts_with("1. Docker 26.1.5+dfsg1 from Debian's docker.io package"),
        "{details}"
    );
    assert_eq!(details.lines().count(), 3, "{details}");
    assert_eq!(
        failure.hints(),
        [Hint::Next(
            "sudo ployz server add --code abc --replace-docker".into()
        )]
    );
    let printed = ployz_ui::exit::plain(&failure);
    assert_eq!(printed.matches("--replace-docker").count(), 1, "{printed}");
    assert!(!printed.contains("next:"), "{printed}");
}

#[test]
fn the_flag_is_the_consent() {
    assert!(
        settle(
            &document(debian_docker()),
            &StoragePreparation::None,
            &consent(true)
        )
        .unwrap()
    );
    assert!(
        !settle(
            &document(DockerFacts::Absent),
            &StoragePreparation::None,
            &consent(false)
        )
        .unwrap()
    );
}

#[test]
fn a_problem_the_flag_cannot_fix_offers_no_flag() {
    let mut unfixable = document(debian_docker());
    unfixable.facts.systemd = false;
    unfixable.assessment = ployz_host::assess(&unfixable.facts);
    let error = settle(&unfixable, &StoragePreparation::None, &consent(false)).unwrap_err();
    assert!(
        matches!(&error, ProvisionError::Blocked(refusal)
            if refusal.blockers.len() == 4
                && refusal.fix.is_none()
                && refusal.fix_note.is_none()
                && refusal.headline == "Ployz can't install on this server yet"),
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
fn the_fix_note_names_the_distribution_and_each_step() {
    let mut facts = document(debian_docker()).facts;
    let replace = [DockerStep::Replace {
        remove: vec!["docker.io".into()],
        takes: Vec::new(),
    }];
    for (id, name, note) in [
        (
            "debian",
            "Debian GNU/Linux",
            "Replaces Debian's Docker packages with Docker's own",
        ),
        (
            "ubuntu",
            "Ubuntu",
            "Replaces Ubuntu's Docker packages with Docker's own",
        ),
        (
            "amzn",
            "Amazon Linux",
            "Replaces Amazon Linux's Docker packages with Docker's own",
        ),
        (
            "rocky",
            "Rocky Linux",
            "Replaces Rocky Linux's Docker packages with Docker's own",
        ),
    ] {
        facts.os.id = id.into();
        facts.os.name = name.into();
        assert_eq!(fix_note(&replace, &facts), note);
    }
    facts.os.id = "debian".into();
    assert_eq!(
        fix_note(
            &[
                DockerStep::SwapBuildx {
                    remove: vec!["docker-buildx".into()]
                },
                DockerStep::TurnOnImageStore
            ],
            &facts
        ),
        "Replaces Debian's Buildx with Docker's, and turns on the containerd image store and restarts Docker"
    );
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
