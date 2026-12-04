use super::*;

fn source() -> SignedSource {
    SignedSource {
        repository_id: 42,
        repository: "acme/web".into(),
        git_ref: "main".into(),
        commit: CommitSha::parse(&"a".repeat(40)).unwrap(),
        policy: PolicyDigest::from_bytes([7; 32]),
    }
}

#[test]
fn every_part_of_a_source_changes_its_image_token() {
    let token = source().image().unwrap();
    let changed = [
        SignedSource {
            repository_id: 43,
            ..source()
        },
        SignedSource {
            repository: "acme/other".into(),
            ..source()
        },
        SignedSource {
            git_ref: "release".into(),
            ..source()
        },
        SignedSource {
            commit: CommitSha::parse(&"b".repeat(40)).unwrap(),
            ..source()
        },
        SignedSource {
            policy: PolicyDigest::from_bytes([8; 32]),
            ..source()
        },
    ];

    assert!(token.starts_with(SOURCE_IMAGE_PREFIX));
    for other in changed {
        assert_ne!(other.image().unwrap(), token, "{other:?}");
    }
}
