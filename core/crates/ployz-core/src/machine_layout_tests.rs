use std::path::{Path, PathBuf};

use super::*;

/// Every literal below is what an installed Machine, its units and every released CLI already use.
#[test]
fn production_layout_keeps_the_paths_installed_machines_use() {
    let layout = MachineLayout::production();
    let table: [(&str, PathBuf, &str); 12] = [
        ("run directory", layout.run_dir().into(), "/run/ployz"),
        ("data directory", layout.data_dir().into(), "/var/lib/ployz"),
        ("socket", layout.socket(), "/run/ployz/ployz.sock"),
        ("fault file", layout.fault_file(), "/run/ployz/fault"),
        (
            "machine pool file",
            layout.machine_pool_file(),
            "/var/lib/ployz-machine-pool",
        ),
        (
            "device pool marker",
            layout.device_pool_marker(),
            "/var/lib/ployz-machine-pool.device",
        ),
        (
            "release cache",
            layout.release_cache_dir(),
            "/var/lib/ployz-releases",
        ),
        (
            "prepare directory",
            layout.prepare_dir(),
            "/var/lib/ployz/prepare",
        ),
        (
            "prepare state",
            layout.prepare_state(),
            "/var/lib/ployz/prepare/state.json",
        ),
        (
            "prepare lock",
            layout.prepare_lock(),
            "/var/lib/ployz/prepare/lock",
        ),
        (
            "prepare ZFS directory",
            layout.prepare_zfs_dir(),
            "/var/lib/ployz/prepare/zfs",
        ),
        ("prepare directory name", PREPARE_DIR_NAME.into(), "prepare"),
    ];
    for (what, path, today) in table {
        assert_eq!(path.as_os_str(), today, "{what}");
    }
}

#[test]
fn a_socket_names_the_run_directory_it_lives_in() {
    assert_eq!(
        MachineLayout::run_dir_of(Path::new("/t/run/ployz.sock")),
        Path::new("/t/run")
    );
    assert_eq!(
        MachineLayout::run_dir_of(Path::new("/")),
        Path::new("/run/ployz")
    );
}

#[test]
fn a_layout_keeps_the_spelling_its_directories_were_given() {
    let layout = MachineLayout::new("/run//ployz/", "/var//lib/ployz/");
    assert_eq!(layout.run_dir().as_os_str(), "/run//ployz/");
    assert_eq!(layout.data_dir().as_os_str(), "/var//lib/ployz/");
    assert_eq!(layout.socket().as_os_str(), "/run//ployz/ployz.sock");
    assert_eq!(
        layout.prepare_state().as_os_str(),
        "/var//lib/ployz/prepare/state.json"
    );
}

#[test]
fn a_layout_under_other_directories_moves_every_file_with_them() {
    let layout = MachineLayout::new("/t/run", "/t/lib/ployz");
    assert_eq!(layout.socket(), Path::new("/t/run/ployz.sock"));
    assert_eq!(
        MachineLayout::socket_in(Path::new("/t/run")),
        layout.socket()
    );
    assert_eq!(
        layout.machine_pool_file(),
        Path::new("/t/lib/ployz-machine-pool")
    );
    assert_eq!(
        layout.device_pool_marker(),
        Path::new("/t/lib/ployz-machine-pool.device")
    );
    assert_eq!(
        layout.prepare_state(),
        Path::new("/t/lib/ployz/prepare/state.json")
    );
}
