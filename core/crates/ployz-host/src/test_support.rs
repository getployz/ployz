use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

use tempfile::TempDir;

pub(crate) fn run_contract_child(
    test: &str,
    root: &Path,
    key: OsString,
    value: OsString,
    completion: &str,
) -> Output {
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("PLOYZ_INSTALLER_CONTRACT_ROOT", root)
        .env("PATH", root.join("commands"))
        .env(key, value)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "contract child {test} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(
        fs::read_to_string(root.join("child-completed")).unwrap(),
        completion,
        "contract child {test} did not complete its fixture",
    );
    output
}

pub(crate) fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

pub(crate) fn fixture(name: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(&format!("ployz-host-{name}-"))
        .tempdir()
        .unwrap()
}
