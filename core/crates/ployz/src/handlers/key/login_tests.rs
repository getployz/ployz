use super::*;

fn step(status: &'static str, keeps_key: bool) -> DeviceStep {
    DeviceStep {
        code: key::public(&[7; 32]).check_code(),
        status,
        keeps_key,
        url: None,
        servers: Vec::new(),
        gaps: Gaps::default(),
    }
}

#[test]
fn a_login_no_server_trusts_yet_leaves_no_device_key() {
    for status in ["pending", "skipped", "unreachable", "partial"] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        LoginKey::read(&config)
            .unwrap()
            .keep(&step(status, false))
            .unwrap();
        assert_eq!(key::load(&key::path(&config)).unwrap(), None, "{status}");
    }
}

#[test]
fn a_login_after_an_unapproved_one_files_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let first = LoginKey::read(&config).unwrap();
    first.keep(&step("pending", false)).unwrap();

    assert_eq!(LoginKey::read(&config).unwrap().public(), first.public());
}

#[test]
fn a_key_a_server_trusts_becomes_the_device_key() {
    for status in ["trusted", "approved", "partial", "no_servers"] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        let login = LoginKey::read(&config).unwrap();
        login.keep(&step(status, true)).unwrap();
        let kept = key::load(&key::path(&config)).unwrap().unwrap();
        assert_eq!(key::public(&kept), login.public(), "{status}");
        assert!(!key::request_path(&config).exists(), "{status}");
    }
}

#[test]
fn a_device_key_already_there_is_filed_and_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let requested = LoginKey::read(&config).unwrap();
    let leftover = key::generate();
    assert!(key::store(&key::path(&config), &leftover).unwrap());

    let login = LoginKey::read(&config).unwrap();
    assert_eq!(login.public(), key::public(&leftover));
    login.keep(&step("pending", false)).unwrap();
    requested.keep(&step("approved", true)).unwrap();

    assert_eq!(key::load(&key::path(&config)).unwrap(), Some(leftover));
    assert!(key::request_path(&config).exists());
}
