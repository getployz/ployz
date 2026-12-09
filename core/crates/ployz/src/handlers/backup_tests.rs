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
