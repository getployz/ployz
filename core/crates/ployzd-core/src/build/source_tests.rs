use super::{actions_builds, unpack};

fn tarball(
    entries: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>),
) -> std::fs::File {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    entries(&mut builder);
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    let mut file = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    file
}

fn file(builder: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>, path: &str, body: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    builder.append_data(&mut header, path, body).unwrap();
}

#[test]
fn a_commit_unpacks_to_its_one_tree() {
    let into = tempfile::tempdir().unwrap();
    let tree = unpack(
        tarball(|builder| file(builder, "owner-repo-abc/Dockerfile", b"FROM scratch\n")),
        into.path(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(tree.join("Dockerfile")).unwrap(),
        b"FROM scratch\n"
    );
}

#[test]
fn a_symlink_in_the_commit_never_lets_a_later_entry_write_outside() {
    let outside = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();
    let tarball = tarball(|builder| {
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        builder
            .append_link(&mut link, "owner-repo-abc/escape", outside.path())
            .unwrap();
        file(builder, "owner-repo-abc/escape/planted", b"x");
    });
    let _ = unpack(tarball, into.path());
    assert!(!outside.path().join("planted").exists());
}

#[test]
fn a_server_leaves_a_commit_that_holds_the_rules_workflow_to_github_actions() {
    let into = tempfile::tempdir().unwrap();
    let tree = unpack(
        tarball(|builder| {
            file(builder, "owner-repo-abc/Dockerfile", b"FROM scratch\n");
            file(
                builder,
                "owner-repo-abc/.github/workflows/ployz-build.yml",
                b"on: push\n",
            );
        }),
        into.path(),
    )
    .unwrap();
    assert!(actions_builds(&tree, ".github/workflows/ployz-build.yml"));
    assert!(!actions_builds(&tree, ".github/workflows/other.yml"));
    // A signed path that climbs out of the commit names no file in it.
    assert!(!actions_builds(
        &tree.join(".github"),
        "../.github/workflows/ployz-build.yml"
    ));
}

#[expect(
    clippy::indexing_slicing,
    reason = "the fixture rule approves one Service"
)]
mod held_rule {
    use std::collections::BTreeMap;

    use ployz_build::remote::SourceAuthority;
    use ployz_core::{
        HoldRuleRequest, Namespace, RequestedServiceSpec, RuleInstall,
        authority::{
            AutoDeployRule, BuildPolicy, CommitAuthority, Signed,
            rule::{PolicyCache, template},
        },
        config::{BuildMethod, ServiceBuildConfig},
    };
    use serde_json::json;

    use super::super::{UNRULED, held_rule_build};
    use crate::machine::local_machine::rule_grant::tests::{
        Fixture, commit, fixture, rule_for, web,
    };

    fn app() -> Namespace {
        Namespace::parse("app").unwrap()
    }

    fn spec(greeting: &str) -> RequestedServiceSpec {
        serde_json::from_value(json!({
            "name": "web",
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "ployz-build/web:pending", "pull_policy": "missing", "command": ["serve", greeting]},
        }))
        .unwrap()
    }

    fn policy(spec: &RequestedServiceSpec) -> BuildPolicy {
        let settings = ServiceBuildConfig {
            build_method: BuildMethod::Dockerfile,
            dockerfile_path: Some("Dockerfile".into()),
            command: None,
        };
        BuildPolicy::derive(
            ".",
            &settings,
            spec,
            ["linux/amd64".to_owned()].into(),
            PolicyCache::Off,
        )
    }

    /// The fixture rule approving `spec` with `policy`, at `generation`.
    fn rule(
        fixture: &Fixture,
        spec: &RequestedServiceSpec,
        policy: BuildPolicy,
        generation: u64,
    ) -> AutoDeployRule {
        let mut rule = rule_for(
            fixture.cluster,
            fixture.machine.record().id(),
            &fixture.signer,
            &fixture.record,
        );
        rule.generation = generation;
        rule.services[0].template = template(spec, &app()).unwrap();
        rule.services[0].policy = Some(policy);
        rule.services[0].secrets = None;
        rule
    }

    fn build(
        fixture: &Fixture,
        rule: &AutoDeployRule,
        checkout: &std::path::Path,
    ) -> Result<(), String> {
        let signed = Signed::sign(rule, &fixture.signer).unwrap();
        let policy = rule.services[0].policy.clone().unwrap();
        held_rule_build(
            &fixture.machine,
            (&app(), &web(), commit()),
            checkout,
            SourceAuthority::Rule {
                rule: Box::new(signed),
                pinned: commit(),
            },
            Some((rule.clone(), policy, CommitAuthority::Head)),
        )
        .map(|_| ())
    }

    #[tokio::test]
    async fn a_server_builds_only_the_held_spec_the_presented_rule_approves_with_its_signed_policy()
    {
        let fixture = fixture().await;
        let checkout = tempfile::tempdir().unwrap();
        std::fs::write(checkout.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        let held = spec("held");
        let generation = rule(&fixture, &held, policy(&held), 3);
        fixture
            .machine
            .hold_rule(HoldRuleRequest {
                install: RuleInstall {
                    rule: Signed::sign(&generation, &fixture.signer).unwrap(),
                    templates: BTreeMap::from([(web(), held.clone())]),
                },
            })
            .await
            .unwrap();
        assert_eq!(build(&fixture, &generation, checkout.path()), Ok(()));

        // Cloud presents a newer generation, signed for another spec with the same build, while
        // the Server still holds the older generation's: the held spec isn't what it approves.
        let other = spec("other");
        assert_eq!(policy(&other), policy(&held));
        let newer = rule(&fixture, &other, policy(&held), 4);
        assert_eq!(
            build(&fixture, &newer, checkout.path()),
            Err(UNRULED.to_owned())
        );

        // The same template with a policy the held spec doesn't derive.
        let mut argued = policy(&held);
        argued.args.insert("EXTRA".into(), "1".into());
        let mismatched = rule(&fixture, &held, argued, 3);
        assert_eq!(
            build(&fixture, &mismatched, checkout.path()),
            Err(UNRULED.to_owned())
        );
    }
}
