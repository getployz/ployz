//! The fake fleet's own checks: a scenario it refuses, and the bin the agent eval runs.

use std::path::{Path, PathBuf};

use ployz_testkit::fake_fleet::{FakeFleet, FakeFleetError, FleetFile, Scenario};
use serde_json::{Value, json};

fn fixture() -> FleetFile {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/machines.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn scenario(value: Value) -> Scenario {
    serde_json::from_value(value).unwrap()
}

#[test]
fn a_scenario_naming_an_unknown_machine_volume_or_command_is_refused() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _guard = runtime.enter();
    let sockets = tempfile::tempdir().unwrap();
    let refused = |value: Value| {
        FakeFleet::start(fixture(), scenario(value), sockets.path(), None)
            .err()
            .unwrap()
    };

    assert!(matches!(
        refused(
            json!({"faults": [{"fault": "disconnect_after", "machine": "web-9", "command": "ensure_container:stopped"}]})
        ),
        FakeFleetError::UnknownMachine(_)
    ));
    assert!(matches!(
        refused(json!({"faults": [{"fault": "disconnect_after", "machine": "web-1", "command": "reboot"}]})),
        FakeFleetError::UnknownCommand(command) if command == "reboot"
    ));
    assert!(matches!(
        refused(
            json!({"drop_volumes": [{"namespace": "app-staging", "volume": "nope", "machine": "web-1"}]})
        ),
        FakeFleetError::UnknownVolume { .. }
    ));
}
