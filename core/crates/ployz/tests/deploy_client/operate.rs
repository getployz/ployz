//! Operating Services: `ps` and `service start|stop|restart` across the Cluster's
//! Servers.

use super::*;
use serde_json::Value;

/// `ployz ARGS` in its own home, away from any ambient sign-in or link, reaching the
/// Cluster through `reach`, the arguments that name its connections.
async fn run_on(reach: &[&str], args: &[&str]) -> std::process::Output {
    let home = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"));
    command.arg("--why=test");
    command
        .current_dir(home.path())
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env("PLOYZ_CONFIG", home.path().join("config.yaml"))
        .env_remove("PLOYZ_KEY")
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .env_remove("PLOYZ_PROJECT")
        .env_remove("PLOYZ_ENV");
    command.args(reach).args(args).output().await.unwrap()
}

/// `ployz --json ARGS` through `--connect`.
async fn ployz(address: &str, args: &[&str]) -> (i32, Value) {
    ployz_on(&["--connect", &format!("tcp://{address}")], args).await
}

/// [`ployz`] through [`run_on`].
async fn ployz_on(reach: &[&str], args: &[&str]) -> (i32, Value) {
    let output = run_on(reach, &[&["--json"], args].concat()).await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json = serde_json::Deserializer::from_str(&stdout)
        .into_iter::<Value>()
        .last()
        .and_then(Result::ok)
        .unwrap_or_else(|| {
            panic!(
                "{args:?}: {stdout} / {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    (output.status.code().unwrap(), json)
}

fn services(result: &Value, key: &str) -> Vec<String> {
    result[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["service"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_server_that_fails_to_answer_makes_the_result_partial() {
    let one = machine('a', "one");
    let two = machine('b', "two");
    let service = DeployService::new(one.clone())
        .with_machines(vec![one.clone(), two.clone()])
        .fail_listing_on(two.machine.id);
    service
        .listed_containers()
        .lock()
        .unwrap()
        .push(running_container(&one, &spec("web")));
    let (address, server) = listening(service).await;
    let address = address.to_string();

    let (code, ps) = ployz(&address, &["ps"]).await;
    assert_eq!(code, 3, "{ps}");
    assert_eq!(ps["containers"].as_array().unwrap().len(), 1, "{ps}");
    assert_eq!(ps["failures"][0]["machine_id"], two.machine.id.to_string());

    let (code, stopped) = ployz(&address, &["service", "stop", "web"]).await;
    assert_eq!(code, 3, "{stopped}");
    assert_eq!(services(&stopped, "containers"), ["app/web"], "{stopped}");
    assert_eq!(stopped["next"], "ployz ps", "{stopped}");
    server.abort();
}

#[tokio::test]
async fn restart_reports_one_restart_or_the_start_that_failed() {
    for fail in [false, true] {
        let machine = machine('a', "one");
        let mut service = DeployService::new(machine.clone());
        if fail {
            service = service.fail_starts("no start");
        }
        service
            .listed_containers()
            .lock()
            .unwrap()
            .push(deployed_container(&machine, &spec("web")));
        let (address, server) = listening(service).await;

        let (code, restarted) = ployz(&address.to_string(), &["service", "restart", "web"]).await;
        let actions = restarted["containers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["action"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        if fail {
            assert_eq!(code, 3, "{restarted}");
            assert!(actions.is_empty(), "{restarted}");
            let message = restarted["container_failures"][0]["error"]["message"]
                .as_str()
                .unwrap();
            assert!(message.contains("no start"), "{message}");
            assert!(
                message.contains("until you start or deploy web"),
                "{message}"
            );
            assert_eq!(restarted["next"], "ployz ps", "{restarted}");
        } else {
            assert_eq!(code, 0, "{restarted}");
            assert_eq!(actions, ["restart"], "{restarted}");
            assert!(restarted.get("next").is_none(), "{restarted}");
        }
        server.abort();
    }
}

/// When a two-copy Service's first copy does not come back, the restart stops there:
/// the other copy is never stopped, so the Service keeps serving, and the result names it.
#[tokio::test]
async fn restart_stops_at_the_first_copy_that_does_not_come_back() {
    let servers = [machine('a', "one"), machine('b', "two")];
    let service = DeployService::new(servers[0].clone())
        .with_machines(servers.to_vec())
        .fail_starts("no start");
    service
        .listed_containers()
        .lock()
        .unwrap()
        .extend(servers.iter().zip(['1', '2']).map(|(server, id)| {
            let mut copy = running_container_in(server, &spec("web"), "app", id);
            copy.try_update(|parts| parts.rotation = Some(ployz_core::CopyRotation::In))
                .unwrap();
            copy
        }));
    let (fleet, server) = serve_fleet(service).await;
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.yaml");
    fleet.write_config(&config);
    let config = config.display().to_string();

    let (code, result) =
        ployz_on(&["--ployz-config", &config], &["service", "restart", "web"]).await;
    let name = |row: &Value| {
        servers
            .iter()
            .find(|server| server.machine.id.to_string() == row["machine_id"].as_str().unwrap())
            .unwrap()
            .machine
            .name
            .to_string()
    };
    assert_eq!(code, 3, "{result}");
    assert!(
        result["containers"].as_array().unwrap().is_empty(),
        "{result}"
    );
    let failed = result["container_failures"].as_array().unwrap();
    let untouched = result["untouched"].as_array().unwrap();
    assert_eq!((failed.len(), untouched.len()), (1, 1), "{result}");
    assert_ne!(name(&failed[0]), name(&untouched[0]), "{result}");
    assert_eq!(
        result["warnings"][1],
        format!(
            "Stopped the restart. The rest are untouched: app/web on {}.",
            name(&untouched[0])
        ),
        "{result}"
    );
    server.abort();
}

#[tokio::test]
async fn restart_returns_once_a_slow_start_passes_its_healthcheck() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone()).turn_healthy_on_release();
    service
        .listed_containers()
        .lock()
        .unwrap()
        .push(deployed_container(&machine, &spec("web")));
    let (address, server) = listening(service.clone()).await;

    let restart =
        tokio::spawn(
            async move { ployz(&address.to_string(), &["service", "restart", "web"]).await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(30), service.health_waited())
        .await
        .expect("the restart never waited for health");
    assert!(!restart.is_finished(), "returned before the start passed");
    service.release_health();
    let (code, restarted) = restart.await.unwrap();
    assert_eq!(code, 0, "{restarted}");
    server.abort();
}

#[tokio::test]
async fn restart_reports_a_start_that_never_passes_its_healthcheck() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone())
        .hold_health()
        .with_effective_healthcheck(ployz_core::HealthcheckSpec::Configured(
            ployz_core::ConfiguredHealthcheck {
                test: ployz_core::HealthcheckCommand::parse(["CMD", "true"]).unwrap(),
                interval_millis: None,
                timeout_millis: None,
                start_period_millis: None,
                start_interval_millis: None,
                retries: None,
                deadline_millis: Some(1_000),
            },
        ));
    service
        .listed_containers()
        .lock()
        .unwrap()
        .push(deployed_container(&machine, &spec("web")));
    let (address, server) = listening(service).await;

    let (code, restarted) = ployz(&address.to_string(), &["service", "restart", "web"]).await;
    assert_eq!(code, 3, "{restarted}");
    assert_eq!(
        restarted["container_failures"][0]["error"]["details"]["type"], "timed_out",
        "{restarted}"
    );
    assert_eq!(restarted["next"], "ployz ps", "{restarted}");
    server.abort();
}
