use super::*;

#[test]
fn a_login_no_server_trusts_yet_leaves_no_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let first = LoginKey::read(&config).unwrap();

    assert_eq!(key::load(&key::path(&config)).unwrap(), None);
    assert_eq!(LoginKey::read(&config).unwrap().public(), first.public());
}

#[test]
fn a_kept_key_becomes_the_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let login = LoginKey::read(&config).unwrap();
    login.keep().unwrap();

    let kept = key::load(&key::path(&config)).unwrap().unwrap();
    assert_eq!(key::public(&kept), login.public());
    assert!(!key::request_path(&config).exists());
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
    requested.keep().unwrap();

    assert_eq!(key::load(&key::path(&config)).unwrap(), Some(leftover));
    assert!(key::request_path(&config).exists());
}
