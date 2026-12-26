use super::*;

fn credentials() -> BucketCredentials {
    BucketCredentials {
        access_key_id: "id".to_owned(),
        secret_access_key: "secret".to_owned(),
    }
}

#[test]
fn a_bucket_url_names_its_endpoint_and_bucket() {
    let access = bucket_at("https://acct.r2.example.com/backups", "auto", credentials()).unwrap();
    assert_eq!(access.endpoint.as_str(), "https://acct.r2.example.com/");
    assert_eq!(access.bucket, "backups");
}

#[test]
fn a_bucket_url_without_https_or_one_bucket_is_refused() {
    for url in [
        "http://acct.r2.example.com/backups",
        "https://acct.r2.example.com",
        "https://acct.r2.example.com/backups/extra",
        "acct.r2.example.com/backups",
    ] {
        assert!(bucket_at(url, "auto", credentials()).is_err(), "{url}");
    }
}

#[test]
fn stdin_takes_exactly_its_lines() {
    let [id, secret] = stdin_lines::<2>("id\nsecret\n".as_bytes(), "--credentials-stdin").unwrap();
    assert_eq!((id.as_str(), secret.as_str()), ("id", "secret"));
    assert!(stdin_lines::<2>("id\n".as_bytes(), "--credentials-stdin").is_err());
    assert!(stdin_lines::<2>("a\nb\nc\n".as_bytes(), "--credentials-stdin").is_err());
}

/// Two Volumes can share a name, one after the other or in two Environments, so only a birth
/// that digests to a backup's Volume names it.
#[test]
fn a_backup_takes_the_name_of_the_volume_it_is_of_and_no_other_of_that_name() {
    let birth = |nonce: u8| super::super::volume::switch::tests::birth("data", nonce);
    let [db, web] = ["db", "web"].map(|name| ServiceName::parse(name).unwrap());
    let named = by_origin([
        (birth(1), Some(db.clone())),
        (birth(1), None),
        (birth(1), Some(web.clone())),
        (birth(2), None),
    ]);
    let of = |nonce| named.get(&VolumeOrigin::of(&birth(nonce)).unwrap());
    assert_eq!(of(1).unwrap().services, [db, web].into());
    assert_eq!(of(1).unwrap().name, "data");
    assert!(of(2).unwrap().services.is_empty());
    assert_eq!(of(3), None);
}
