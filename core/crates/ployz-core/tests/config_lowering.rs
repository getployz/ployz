#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use ployz_core::config::{ConfigError, lower_deployment, parse_service_config};
use serde_json::{Value, json};

/// Lower a JSON deployment input, answering JSON as Cloud's worker reads it.
fn lowered(value: Value) -> Result<Value, ConfigError> {
    lower_deployment(serde_json::from_value(value).unwrap())
        .map(|intent| serde_json::to_value(intent).unwrap())
}

#[test]
fn lowering_owns_port_defaults_and_domain_overrides() {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
        "healthcheck":{"type":"http","path":"/health","timeoutSeconds":10},"restartPolicy":"on-failure",
        "routes":[{"id":"00000000-0000-4000-8000-000000000001","hostname":"app.example.com","targetPort":null}]
    });
    let lower = |config: Value, env: Value| {
        lowered(json!({
            "namespace":"production","snapshots":[{"config":config,"resolvedEnv":env}]
        }))
    };

    for (env, expected_port) in [(json!({}), 8080), (json!({"PORT":"3000"}), 3000)] {
        let intent = lower(config.clone(), env).unwrap();
        let spec = &intent["target"][0];
        assert_eq!(
            spec["container"]["environment"]["PORT"],
            expected_port.to_string()
        );
        assert_eq!(spec["container"]["healthcheck"]["port"], expected_port);
        assert_eq!(spec["ports"][0]["container_port"], expected_port);
    }

    let mut explicit = config.clone();
    explicit["routes"][0]["targetPort"] = json!(80);
    let intent = lower(explicit.clone(), json!({"PORT":"3000"})).unwrap();
    assert_eq!(intent["target"][0]["ports"][0]["container_port"], 80);
    assert_eq!(
        intent["target"][0]["container"]["environment"]["PORT"],
        "3000"
    );
    assert_eq!(intent["target"][0]["container"]["healthcheck"]["port"], 80);

    let mut unrouted = config.clone();
    unrouted["routes"] = json!([]);
    for invalid in ["", "0", "65536", "not-a-port"] {
        assert_eq!(
            lower(unrouted.clone(), json!({"PORT":invalid}))
                .unwrap_err()
                .path,
            "healthcheck"
        );
        let mut automatic = config.clone();
        automatic["healthcheck"] = json!({"type":"none"});
        assert_eq!(
            lower(automatic, json!({"PORT":invalid})).unwrap_err().path,
            "routes"
        );
    }

    assert!(lower(explicit, json!({"PORT":"not-a-port"})).is_ok());
}

#[test]
fn http_healthcheck_probes_its_port_else_the_port_domains_send_traffic_to() {
    let lower_with = |check_port: Option<u16>, targets: &[Value], env: Value| {
        let routes: Vec<Value> = targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                json!({"id":format!("00000000-0000-4000-8000-00000000000{index}"),
                    "hostname":format!("app{index}.example.com"),"targetPort":target})
            })
            .collect();
        let config = json!({"version":2,"privateDns":"web",
            "source":{"version":1,"type":"image","image":"nginx","credentials":{"type":"none"}},
            "healthcheck":{"type":"http","path":"/","port":check_port,"timeoutSeconds":10},"restartPolicy":"on-failure",
            "routes":routes
        });
        lowered(json!({
            "namespace":"production","snapshots":[{"config":config,"resolvedEnv":env}]
        }))
        .unwrap()["target"][0]["container"]
            .clone()
    };
    let healthcheck_port = |targets: &[Value], env: Value| {
        lower_with(None, targets, env)["healthcheck"]["port"].clone()
    };
    let injected_port = |check_port: Option<u16>, targets: &[Value]| {
        lower_with(check_port, targets, json!({}))["environment"]["PORT"].clone()
    };

    assert_eq!(
        lower_with(Some(9000), &[json!(80)], json!({"PORT":"3000"}))["healthcheck"]["port"],
        9000
    );
    assert_eq!(injected_port(Some(9000), &[]), Value::Null);
    assert_eq!(injected_port(None, &[json!(80)]), Value::Null);
    assert_eq!(injected_port(None, &[]), json!("8080"));
    assert_eq!(injected_port(None, &[json!(80), json!(81)]), json!("8080"));
    assert_eq!(injected_port(Some(9000), &[Value::Null]), json!("8080"));

    assert_eq!(healthcheck_port(&[json!(80)], json!({})), 80);
    assert_eq!(healthcheck_port(&[json!(80)], json!({"PORT":"8080"})), 80);
    assert_eq!(
        healthcheck_port(&[Value::Null], json!({"PORT":"3000"})),
        3000
    );
    assert_eq!(
        healthcheck_port(&[json!(80), json!(81)], json!({"PORT":"3000"})),
        3000
    );
}

#[test]
fn lowering_keeps_every_service_in_the_environments_region_and_default_without_one() {
    let service = |name: &str| {
        json!({"config":{"version":2,"privateDns":name,
            "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
            "healthcheck":{"type":"none"},"restartPolicy":"on-failure"},"resolvedEnv":{}})
    };
    let constraints = |region: Option<&str>| {
        let mut input =
            json!({"namespace":"production","snapshots":[service("web"),service("api")]});
        if let Some(region) = region {
            input["region"] = json!(region);
        }
        let intent = lowered(input).unwrap();
        [0, 1].map(|service| intent["target"][service]["placement"]["constraints"].clone())
    };

    assert_eq!(
        constraints(Some("fsn")),
        [
            json!(["node.labels.region==fsn"]),
            json!(["node.labels.region==fsn"])
        ]
    );
    assert_eq!(
        constraints(None),
        [
            json!(["node.labels.region==default"]),
            json!(["node.labels.region==default"])
        ]
    );
}

#[test]
fn lowering_runs_replicas_by_region_in_their_regions_and_not_the_default_one() {
    let service = |name: &str, replicas: Value| {
        json!({"config":{"version":2,"privateDns":name,"replicas":replicas,
            "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
            "healthcheck":{"type":"none"},"restartPolicy":"on-failure"},"resolvedEnv":{}})
    };
    let intent = lowered(json!({"namespace":"production","region":"syd","snapshots":[
        service("web", json!({"fsn":2,"syd":1})),
        service("api", json!(2)),
    ]}))
    .unwrap();
    let (web, api) = (&intent["target"][0], &intent["target"][1]);

    assert_eq!(web["regions"], json!({"fsn":2,"syd":1}));
    assert_eq!(web["placement"]["constraints"], json!([]));
    assert_eq!(web["mode"]["replicas"], 3);
    assert_eq!(api.get("regions"), None);
    assert_eq!(
        api["placement"]["constraints"],
        json!(["node.labels.region==syd"])
    );
}

/// Scale to zero is not a Deploy: lowering refuses it, and removing the Service
/// is what retires its last copy.
#[test]
fn lowering_refuses_zero_replicas() {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
        "healthcheck":{"type":"none"},"restartPolicy":"on-failure","replicas":0
    });
    let error = lowered(json!({
        "namespace":"production","snapshots":[{"config":config,"resolvedEnv":{}}]
    }))
    .unwrap_err();
    assert_eq!(error.path, "replicas");
}

#[test]
fn lowering_a_memory_limit_gives_its_whole_bytes() {
    // 15MiB stored as GB multiplies back to a hair under its bytes.
    for (gb, bytes) in [
        (1.073_741_824, 1_073_741_824_i64),
        (0.015_728_64, 15_728_640),
    ] {
        let config = json!({"version":2,"privateDns":"api",
            "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
            "healthcheck":{"type":"none"},"restartPolicy":"on-failure","memLimit":gb
        });
        let intent = lowered(json!({
            "namespace":"production","snapshots":[{"config":config,"resolvedEnv":{}}]
        }))
        .unwrap();
        assert_eq!(
            intent["target"][0]["container"]["resources"]["memory_bytes"],
            bytes
        );
    }
}

#[test]
fn lowering_carries_the_update_order_and_leaves_an_unset_one_to_the_deploy() {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
        "healthcheck":{"type":"none"},"restartPolicy":"unless-stopped"
    });
    let order = |authored: Option<&str>| {
        let mut config = config.clone();
        if let Some(authored) = authored {
            config["updateOrder"] = json!(authored);
        }
        let intent = lowered(json!({
            "namespace":"production","snapshots":[{"config":config,"resolvedEnv":{}}]
        }))
        .unwrap();
        intent["target"][0]["update"]["order"].clone()
    };
    assert_eq!(order(Some("start-first")), json!("start_first"));
    assert_eq!(order(Some("stop-first")), json!("stop_first"));
    assert_eq!(order(Some("rolling")), json!("rolling"));
    assert_eq!(order(None), Value::Null);

    let parsed = parse_service_config(config.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(parsed).unwrap().get("updateOrder"),
        None,
        "an unset order is not written, so stored documents hash as before"
    );
}

#[test]
fn lowering_retains_commands_limits_restart_and_network_ownership() {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"registry.test/api@sha256:captured","credentials":{"type":"none"}},
        "startCommand":"exec app","preDeployCommand":"migrate","healthcheck":{"type":"none"},
        "restartPolicy":"on-failure","maxRetries":7,"cpuLimit":0.5,"memLimit":2,"replicas":3,
        "routes":[{"id":"00000000-0000-4000-8000-000000000001","hostname":"app.example.com","targetPort":8080}],
        "mounts":[{"volumeResourceId":"00000000-0000-4000-8000-000000000002","volumeName":"Renamed","mountPath":"/data"}]
    });
    let lower = |config: Value| {
        lowered(json!({
            "namespace":"production","snapshots":[{"config":config,"resolvedEnv":{"TOKEN":"authorized-secret","PORT":"8080"}}],
            "volumes":[{"volumeResourceId":"00000000-0000-4000-8000-000000000002","storage":{"kind":"docker"}}]
        }))
    };
    let intent = lower(config.clone()).unwrap();
    let spec = &intent["target"][0];
    assert_eq!(
        spec["container"]["image"],
        "registry.test/api@sha256:captured"
    );
    assert_eq!(spec["container"]["entrypoint"], json!(["exec", "app"]));
    assert_eq!(spec["container"]["command"], json!([]));
    assert_eq!(
        spec["pre_deploy"]["command"],
        json!(["/bin/sh", "-c", "migrate"])
    );
    assert_eq!(spec["container"]["resources"]["cpu_nanos"], 500_000_000);
    assert_eq!(
        spec["container"]["resources"]["memory_bytes"],
        2_000_000_000_i64
    );
    assert_eq!(
        spec["container"]["restart"],
        json!({"name":"on-failure","maximum_retry_count":7})
    );
    assert_eq!(spec["mode"]["replicas"], 3);
    assert_eq!(spec["ports"].as_array().unwrap().len(), 1);
    assert_eq!(
        spec["mounts"][0]["volume"],
        "vol-00000000-0000-4000-8000-000000000002"
    );
    assert_eq!(intent["options"]["selected"], json!([{"name":"api"}]));
    let healthcheck = |authored: Value| {
        let mut config = config.clone();
        config["healthcheck"] = authored;
        lower(config).unwrap()["target"][0]["container"]["healthcheck"].take()
    };
    assert_eq!(
        healthcheck(json!({"type":"http","path":"/health","timeoutSeconds":10})),
        json!({"state":"http","path":"/health","port":8080,"timeout_seconds":10})
    );
    assert_eq!(
        healthcheck(json!({"type":"none"})),
        json!({"state":"disabled"}),
        "an image's own HEALTHCHECK never runs under Cloud"
    );
    assert_eq!(
        healthcheck(
            json!({"type":"command","command":"pg_isready -h 127.0.0.1","timeoutSeconds":90})
        ),
        json!({
            "state":"configured","test":["CMD-SHELL","pg_isready -h 127.0.0.1"],
            "interval_millis":10_000,"timeout_millis":5_000,"start_period_millis":90_000,
            "start_interval_millis":1_000,"retries":3,"deadline_millis":90_000
        })
    );
    assert_eq!(
        healthcheck(json!({"type":"command","command":["snuba","health"],"timeoutSeconds":90}))["test"],
        json!(["CMD", "snuba", "health"]),
        "arguments run without a shell"
    );
}

#[test]
fn lowering_explains_root_and_colliding_mount_destinations() {
    for (paths, message) in [
        (
            vec!["/data/.."],
            "A volume cannot mount at the container root /",
        ),
        (
            vec!["/data", "/x/../data"],
            "Two mounts resolve to the same container path",
        ),
    ] {
        let ids = [
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        ];
        let mounts: Vec<_> = paths
            .iter()
            .zip(ids)
            .map(|(path, id)| {
                json!({
                    "volumeResourceId": id, "volumeName": "data", "mountPath": path,
                })
            })
            .collect();
        let error = lowered(json!({
            "namespace": "production",
            "snapshots": [{ "config": {
                "version": 2, "privateDns": "api",
                "source": { "version": 1, "type": "image", "image": "nginx:stable", "credentials": { "type": "none" } },
                "healthcheck": { "type": "none" }, "restartPolicy": "on-failure",
                "mounts": mounts,
            } }],
            "volumes": ids.map(|id| json!({ "volumeResourceId": id, "storage": { "kind": "docker" } })),
        })).unwrap_err();
        assert_eq!(error.path, "mounts", "{paths:?}: {error}");
        assert_eq!(error.message, message);
    }
}

fn lower_hook(pre_deploy: Option<&str>, setup: Value) -> Result<Value, ConfigError> {
    lower_hook_of(json!(pre_deploy), setup)
}

fn lower_hook_of(pre_deploy: Value, setup: Value) -> Result<Value, ConfigError> {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
        "preDeployCommand":pre_deploy,"healthcheck":{"type":"none"},"restartPolicy":"on-failure"
    });
    let mut snapshot = json!({"config":config});
    if !setup.is_null() {
        snapshot["setupCommands"] = setup;
    }
    lowered(json!({
        "namespace":"production","snapshots":[snapshot]
    }))
    .map(|intent| intent["target"][0]["pre_deploy"]["command"].clone())
}

/// Run a lowered hook command the way the Hook Container does: argv, no extra shell.
fn run(command: &Value) -> (bool, String) {
    let argv: Vec<&str> = command
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let output = std::process::Command::new(argv[0])
        .args(&argv[1..])
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn setup_commands_run_after_the_own_command_each_as_it_would_alone() {
    assert_eq!(
        lower_hook(Some("migrate"), Value::Null).unwrap(),
        json!(["/bin/sh", "-c", "migrate"])
    );
    assert_eq!(lower_hook(None, json!([])).unwrap(), Value::Null);

    // A trailing comment and quotes in either command change nothing else.
    let hook = lower_hook(
        Some(r#"echo "own 'one'" # trailing comment"#),
        json!([r#"echo 'setup "two"'"#]),
    )
    .unwrap();
    assert_eq!(run(&hook), (true, "own 'one'\nsetup \"two\"\n".into()));

    let hook = lower_hook(None, json!(["echo alone # note"])).unwrap();
    assert_eq!(hook, json!(["/bin/sh", "-c", "echo alone # note"]));
    assert_eq!(run(&hook), (true, "alone\n".into()));

    let hook = lower_hook(None, json!(["echo 1", "echo 2 #", "echo 3"])).unwrap();
    assert_eq!(run(&hook), (true, "1\n2\n3\n".into()));

    let hook = lower_hook(Some("echo own; exit 3"), json!(["echo setup"])).unwrap();
    assert_eq!(run(&hook), (false, "own\n".into()));
    let hook = lower_hook(Some("true"), json!(["echo 1; false", "echo 2"])).unwrap();
    assert_eq!(run(&hook), (false, "1\n".into()));
}

#[test]
fn a_pre_deploy_command_given_as_arguments_runs_without_a_shell() {
    let hook = lower_hook_of(json!(["echo", "a b", "$HOME"]), Value::Null).unwrap();
    assert_eq!(hook, json!(["echo", "a b", "$HOME"]));
    assert_eq!(run(&hook), (true, "a b $HOME\n".into()));
}

#[test]
fn pre_deploy_arguments_beside_setup_commands_run_exactly_as_given() {
    let hook = lower_hook_of(json!(["echo", "it's", "$HOME"]), json!(["echo setup"])).unwrap();
    assert_eq!(run(&hook), (true, "it's $HOME\nsetup\n".into()));
}

#[test]
fn setup_commands_follow_pre_deploy_command_rules() {
    let hook = lower_hook(None, json!(["  seed  "])).unwrap();
    assert_eq!(hook, json!(["/bin/sh", "-c", "seed"]));
    for refused in [json!(["  "]), json!(["x".repeat(2001)])] {
        assert_eq!(
            lower_hook(Some("migrate"), refused).unwrap_err().path,
            "setupCommands"
        );
    }
}

/// Snapshots whose `PORT` references name other Services by lineage; each Service owns one producer.
fn referencing(edges: &[(&str, &[&str])]) -> Value {
    let snapshots: Vec<Value> = edges
        .iter()
        .map(|(name, references)| {
            let env: serde_json::Map<String, Value> = references
                .iter()
                .enumerate()
                .map(|(index, dependency)| {
                    (format!("REF_{index}"), json!({"kind":"literal","value":"display-only","parts":[
                        {"kind":"ref","owner":{"scope":"service","lineageId":format!("lineage-{dependency}")},"key":"PORT"}
                    ]}))
                })
                .collect();
            json!({"serviceId":format!("id-{name}"),"resolvedEnv":{"PORT":"3000"},"config":{
                "version":2,"privateDns":name,
                "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
                "healthcheck":{"type":"none"},"restartPolicy":"unless-stopped","env":env
            }})
        })
        .collect();
    let lineages: serde_json::Map<String, Value> = edges
        .iter()
        .map(|(name, _)| (format!("lineage-{name}"), json!(format!("id-{name}"))))
        .collect();
    json!({"namespace":"production","snapshots":snapshots,"lineages":lineages})
}

fn dependencies(value: &Value) -> Value {
    lowered(value.clone()).unwrap()["dependencies"].clone()
}

#[test]
fn frozen_references_order_the_deploy_by_identity_not_display_text() {
    let mut input = referencing(&[
        ("app", &["postgres", "postgres", "app", "absent"]),
        ("postgres", &[]),
    ]);
    input["snapshots"][0]["config"]["env"]["LITERAL"] =
        json!({"kind":"literal","value":"${{postgres.PORT}}"});
    assert_eq!(
        dependencies(&input),
        json!({"app":[{"service":"postgres","condition":"service_started"}]})
    );
    input["snapshots"][1]["config"]["healthcheck"] =
        json!({"type":"http","path":"/health","timeoutSeconds":10});
    assert_eq!(
        dependencies(&input)["app"],
        json!([{"service":"postgres","condition":"service_healthy"}])
    );
    input["snapshots"][1]["config"]["healthcheck"] =
        json!({"type":"command","command":"pg_isready","timeoutSeconds":10});
    assert_eq!(
        dependencies(&input)["app"],
        json!([{"service":"postgres","condition":"service_healthy"}])
    );
    input["snapshots"][1]["config"]["source"] = json!({"version":1,"type":"empty","rootDir":"/"});
    assert_eq!(dependencies(&input), json!({}));
}

fn ordered(edges: &[(&str, &[&str])], after: &[(&str, &[&str])]) -> Value {
    let mut input = referencing(edges);
    for (name, names) in after {
        let snapshot = input["snapshots"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|snapshot| snapshot["config"]["privateDns"] == json!(name))
            .unwrap();
        snapshot["config"]["after"] = json!(names);
    }
    input
}

#[test]
fn after_orders_services_that_share_no_reference() {
    let mut input = ordered(
        &[("consumer", &[]), ("snuba-api", &[]), ("db", &[])],
        &[("consumer", &["snuba-api", "db"])],
    );
    assert_eq!(
        dependencies(&input),
        json!({"consumer":[
            {"service":"db","condition":"service_started"},
            {"service":"snuba-api","condition":"service_started"}
        ]})
    );
    input["snapshots"][1]["config"]["healthcheck"] =
        json!({"type":"command","command":["snuba","health"],"timeoutSeconds":10});
    assert_eq!(
        dependencies(&input)["consumer"][1],
        json!({"service":"snuba-api","condition":"service_healthy"})
    );
    let input = ordered(&[("consumer", &[])], &[("consumer", &["not-shipped"])]);
    assert_eq!(dependencies(&input), json!({}));
}

#[test]
fn after_refuses_a_cycle() {
    type Edges<'a> = &'a [(&'a str, &'a [&'a str])];
    let cases: [(Edges, Edges); 2] = [
        (&[("a", &[]), ("b", &[])], &[("a", &["b"]), ("b", &["a"])]),
        (&[("a", &[]), ("b", &["a"])], &[("a", &["b"])]),
    ];
    for (edges, after) in cases {
        let error = lowered(ordered(edges, after)).unwrap_err();
        assert_eq!(error.path, "after", "{edges:?} {after:?}");
    }
}

#[test]
fn reference_cycles_drop_only_their_own_edges() {
    let input = referencing(&[
        ("app", &["a"]),
        ("a", &["b", "db"]),
        ("b", &["c"]),
        ("c", &["a"]),
        ("db", &[]),
    ]);
    assert_eq!(
        dependencies(&input),
        json!({
            "app":[{"service":"a","condition":"service_started"}],
            "a":[{"service":"db","condition":"service_started"}]
        })
    );
}

fn mounting(services: Value, configs: &[(&str, &str, &[&str], Value)]) -> Value {
    let configs: Vec<Value> = configs
        .iter()
        .map(|(id, name, references, files)| {
            json!({"configResourceId": id, "name": name, "files": files,
                "references": references.iter().map(|lineage| format!("lineage-{lineage}")).collect::<Vec<_>>()})
        })
        .collect();
    json!({"namespace": "production", "snapshots": services, "configs": configs})
}

fn web(configs: Value) -> Value {
    json!({"serviceId": "id-web", "config": {
        "version": 2, "privateDns": "web",
        "source": {"version": 1, "type": "image", "image": "nginx:stable", "credentials": {"type": "none"}},
        "healthcheck": {"type": "none"}, "restartPolicy": "on-failure", "configs": configs,
    }})
}

#[test]
fn each_config_file_mounts_read_only_at_its_own_path_with_its_mode_and_owner() {
    let files = json!({
        "config.yml": {"content": "dsn: redis.internal\n", "mode": "0444", "uid": 0, "gid": 0},
        "certs/ca.pem": {"content": "pem", "mode": "0600", "uid": 1000, "gid": 1001},
    });
    let intent = lowered(mounting(
        json!([web(json!([
            {"configResourceId": "cfg-sentry", "configName": "sentry", "mountDir": "/etc/sentry"},
            {"configResourceId": "cfg-sentry", "configName": "sentry", "mountDir": "/srv/sentry"},
            {"configResourceId": "cfg-gone", "configName": "gone", "mountDir": "/etc/gone"},
        ]))]),
        &[("cfg-sentry", "sentry", &[], files)],
    ))
    .unwrap();
    let service = &intent["target"][0];
    assert_eq!(
        service["configs"],
        json!([
            {"name": "sentry/certs/ca.pem", "content": b"pem".to_vec()},
            {"name": "sentry/config.yml", "content": b"dsn: redis.internal\n".to_vec()},
        ])
    );
    let mount = |name: &str, target: &str, mode: u32, uid: u32, gid: u32| json!({"config_name": name, "target": target, "mode": mode, "uid": uid, "gid": gid});
    assert_eq!(
        service["container"]["config_mounts"],
        json!([
            mount(
                "sentry/certs/ca.pem",
                "/etc/sentry/certs/ca.pem",
                0o600,
                1000,
                1001
            ),
            mount("sentry/config.yml", "/etc/sentry/config.yml", 0o444, 0, 0),
            mount(
                "sentry/certs/ca.pem",
                "/srv/sentry/certs/ca.pem",
                0o600,
                1000,
                1001
            ),
            mount("sentry/config.yml", "/srv/sentry/config.yml", 0o444, 0, 0),
        ])
    );
}

#[test]
fn a_config_file_and_a_volume_cannot_share_a_container_path() {
    let mut input = mounting(
        json!([web(json!([
            {"configResourceId": "cfg-sentry", "configName": "sentry", "mountDir": "/data"},
        ]))]),
        &[(
            "cfg-sentry",
            "sentry",
            &[],
            json!({"x": {"content": "", "mode": "0444", "uid": 0, "gid": 0}}),
        )],
    );
    let volume = "00000000-0000-4000-8000-000000000002";
    input["snapshots"][0]["config"]["mounts"] =
        json!([{"volumeResourceId": volume, "volumeName": "data", "mountPath": "/data/x"}]);
    input["volumes"] = json!([{"volumeResourceId": volume, "storage": {"kind": "docker"}}]);
    let error = lowered(input).unwrap_err();
    assert_eq!(error.path, "mounts");
    assert_eq!(
        error.message,
        "Two mounts resolve to the same container path"
    );
}

fn referencing_configs(
    edges: &[(&str, &[&str])],
    mounts: &[(&str, &[&str])],
    configs: &[(&str, &[&str])],
) -> Value {
    let mut input = referencing(edges);
    for (service, mounted) in mounts {
        let index = edges.iter().position(|(name, _)| name == service).unwrap();
        input["snapshots"][index]["config"]["configs"] = mounted
            .iter()
            .map(|config| json!({"configResourceId": format!("cfg-{config}"), "configName": config, "mountDir": format!("/etc/{config}")}))
            .collect();
    }
    input["configs"] = configs
        .iter()
        .map(|(config, references)| {
            json!({"configResourceId": format!("cfg-{config}"), "name": config,
                "references": references.iter().map(|lineage| format!("lineage-{lineage}")).collect::<Vec<_>>(),
                "files": {"f": {"content": "", "mode": "0444", "uid": 0, "gid": 0}}})
        })
        .collect();
    input
}

#[test]
fn a_service_waits_for_what_its_mounted_configs_reference() {
    let mut input = referencing_configs(
        &[("web", &[]), ("postgres", &[]), ("redis", &[])],
        &[("web", &["sentry"])],
        &[("sentry", &["postgres", "redis", "web"])],
    );
    input["snapshots"][1]["config"]["healthcheck"] =
        json!({"type":"http","path":"/health","timeoutSeconds":10});
    assert_eq!(
        dependencies(&input),
        json!({"web":[
            {"service":"postgres","condition":"service_healthy"},
            {"service":"redis","condition":"service_started"},
        ]})
    );
}

#[test]
fn config_reference_cycles_drop_only_their_own_edges() {
    let input = referencing_configs(
        &[("app", &["a"]), ("a", &[]), ("b", &["a"]), ("db", &[])],
        &[("a", &["shared"])],
        &[("shared", &["b", "db"])],
    );
    let intent = lowered(input).unwrap();
    assert_eq!(
        intent["dependencies"],
        json!({
            "app":[{"service":"a","condition":"service_started"}],
            "a":[{"service":"db","condition":"service_started"}]
        })
    );
    let names: Vec<&Value> = intent["target"]
        .as_array()
        .unwrap()
        .iter()
        .map(|service| &service["name"])
        .collect();
    assert_eq!(
        names,
        [&json!("app"), &json!("a"), &json!("b"), &json!("db")]
    );
}

#[test]
fn start_command_follows_how_the_image_was_built() {
    let start = r#"echo "$PORT" && serve --port $PORT"#;
    let lower = |built_with: Value, start: Value| {
        let config = json!({"version":2,"privateDns":"api",
            "source":{"version":1,"type":"image","image":"registry.test/api:1","credentials":{"type":"none"}},
            "startCommand":start,"preDeployCommand":"migrate","healthcheck":{"type":"none"},
            "restartPolicy":"on-failure"
        });
        let intent = lowered(json!({"namespace":"production",
            "snapshots":[{"config":config,"resolvedEnv":{},"builtWith":built_with}]}))
        .unwrap();
        let container = &intent["target"][0]["container"];
        assert_eq!(
            intent["target"][0]["pre_deploy"]["command"],
            json!(["/bin/sh", "-c", "migrate"])
        );
        (
            container["entrypoint"].clone(),
            container["command"].clone(),
        )
    };
    // Railpack's `/bin/bash -c` ENTRYPOINT runs the whole string as a script.
    assert_eq!(
        lower(json!("railpack"), json!(start)),
        (json!([]), json!([start]))
    );
    // Pulled and Dockerfile images exec it without a shell, cut at `&&`.
    for built_with in [Value::Null, json!("dockerfile")] {
        assert_eq!(
            lower(built_with, json!(start)),
            (json!(["echo", "$PORT"]), json!([]))
        );
    }
    // Nothing left to run keeps the image's own ENTRYPOINT and CMD, as no command does.
    for start in [json!("&& serve"), Value::Null] {
        assert_eq!(lower(Value::Null, start), (json!([]), json!([])));
    }
    let error = lowered(json!({"namespace":"production","snapshots":[{"resolvedEnv":{},"config":{
        "version":2,"privateDns":"api","startCommand":"serve 'unclosed",
        "source":{"version":1,"type":"image","image":"registry.test/api:1","credentials":{"type":"none"}},
        "healthcheck":{"type":"none"},"restartPolicy":"on-failure"}}]}))
    .unwrap_err();
    assert_eq!(error.path, "startCommand");
}

fn start_lowered(start: Value, replace: Value, built_with: Value) -> (Value, Value, Value) {
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"postgres:17","credentials":{"type":"none"}},
        "startCommand":start,"replaceEntrypoint":replace,"healthcheck":{"type":"none"},
        "restartPolicy":"on-failure"
    });
    let intent = lowered(json!({"namespace":"production",
        "snapshots":[{"config":config,"resolvedEnv":{},"builtWith":built_with}]}))
    .unwrap();
    let container = &intent["target"][0]["container"];
    (
        container["entrypoint"].clone(),
        container["command"].clone(),
        container["stop_signal"].clone(),
    )
}

#[test]
fn a_kept_entrypoint_takes_the_start_command_as_its_arguments() {
    assert_eq!(
        start_lowered(
            json!("postgres -c shared_buffers=256MB"),
            json!(false),
            Value::Null
        ),
        (
            json!([]),
            json!(["postgres", "-c", "shared_buffers=256MB"]),
            Value::Null
        )
    );
    assert_eq!(
        start_lowered(
            json!(["postgres", "-c", "a b"]),
            json!(false),
            json!("dockerfile")
        ),
        (json!([]), json!(["postgres", "-c", "a b"]), Value::Null)
    );
}

#[test]
fn a_replaced_or_older_entrypoint_runs_the_start_command_instead() {
    for replace in [json!(true), Value::Null] {
        assert_eq!(
            start_lowered(
                json!(["pgbouncer", "/etc/pgbouncer.ini"]),
                replace,
                Value::Null
            ),
            (
                json!(["pgbouncer", "/etc/pgbouncer.ini"]),
                json!([]),
                json!("SIGTERM")
            )
        );
    }
}

#[test]
fn railpack_runs_a_line_in_its_shell_and_arguments_instead() {
    assert_eq!(
        start_lowered(json!("serve && x"), json!(false), json!("railpack")),
        (json!([]), json!(["serve && x"]), json!("SIGTERM"))
    );
    assert_eq!(
        start_lowered(
            json!(["serve", "--port", "80"]),
            json!(false),
            json!("railpack")
        ),
        (
            json!(["serve", "--port", "80"]),
            json!([]),
            json!("SIGTERM")
        )
    );
}

/// A Deploy reads a Volume an earlier Deploy applied as one a Down Server may hold,
/// of either kind, so the Deploy Intent lists both (#3526).
#[test]
fn lowering_lists_every_kind_of_volume_an_earlier_deploy_applied() {
    let config = json!({"version":2,"privateDns":"web","healthcheck":{"type":"none"},
    "restartPolicy":"on-failure",
    "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
    "mounts":[
        {"volumeResourceId":"docker","volumeName":"cache","mountPath":"/cache"},
        {"volumeResourceId":"managed","volumeName":"data","mountPath":"/data"},
        {"volumeResourceId":"fresh","volumeName":"new","mountPath":"/new"}
    ]});
    let intent = lowered(json!({
        "namespace":"app","snapshots":[{"config":config}],
        "volumes":[
            {"volumeResourceId":"docker","storage":{"kind":"docker"},"deployed":true},
            {"volumeResourceId":"managed","storage":{"kind":"provisioned","maximumBytes":1_073_741_824},"deployed":true},
            {"volumeResourceId":"fresh","storage":{"kind":"docker"}}
        ]
    }))
    .unwrap();

    assert_eq!(
        intent["deployed_volumes"],
        json!(["app_vol-docker", "app_vol-managed"])
    );
}

/// A Volume with Shared Writes on reaches the Server in the spec of each Container
/// that mounts it, so the Server lets that Container run beside another writer. A
/// Volume without them is left out, and the Server keeps it to one.
#[test]
fn lowering_names_the_volumes_a_container_may_share() {
    let config = json!({"version":2,"privateDns":"web","healthcheck":{"type":"none"},
    "restartPolicy":"on-failure",
    "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
    "mounts":[
        {"volumeResourceId":"shared","volumeName":"uploads","mountPath":"/uploads"},
        {"volumeResourceId":"alone","volumeName":"data","mountPath":"/data"}
    ]});
    let intent = lowered(json!({
        "namespace":"app","snapshots":[{"config":config}],
        "volumes":[
            {"volumeResourceId":"shared","storage":{"kind":"provisioned","maximumBytes":1_073_741_824},"sharedWrites":true},
            {"volumeResourceId":"alone","storage":{"kind":"provisioned","maximumBytes":1_073_741_824}}
        ]
    }))
    .unwrap();

    assert_eq!(
        intent["target"][0]["container"]["shared_writes"],
        json!(["vol-shared"]),
        "{intent}"
    );
}

/// The Machine reads a Container's sharing from labels fixed at create, so a Deploy
/// that turns Shared Writes on or off replaces each Container that mounts the Volume,
/// and one that leaves it alone keeps them.
#[test]
fn turning_shared_writes_on_or_off_replaces_the_containers_that_mount_it() {
    let spec = |shared: bool| {
        let config = json!({"version":2,"privateDns":"web","healthcheck":{"type":"none"},
        "restartPolicy":"on-failure",
        "source":{"version":1,"type":"image","image":"nginx:stable","credentials":{"type":"none"}},
        "mounts":[{"volumeResourceId":"data","volumeName":"data","mountPath":"/data"}]});
        let intent = lower_deployment(
            serde_json::from_value(json!({
                "namespace":"app","snapshots":[{"config":config}],
                "volumes":[{"volumeResourceId":"data","storage":{"kind":"provisioned","maximumBytes":1_073_741_824},"sharedWrites":shared}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut requested = intent.target.into_iter().next().unwrap();
        requested.mount_graph = requested
            .mount_graph
            .scope_to_namespace(&intent.namespace)
            .unwrap();
        requested
    };
    let running = |shared: bool| {
        spec(shared)
            .to_resolved(ployz_core::ServiceId::random(), Default::default())
            .unwrap()
    };

    for (was, now) in [(false, true), (true, false)] {
        assert_eq!(
            ployz_core::compare_specs(&running(was), &spec(now)),
            ployz_core::SpecChange::NeedsRecreate,
            "shared writes {was} -> {now}"
        );
    }
    for same in [false, true] {
        assert_eq!(
            ployz_core::compare_specs(&running(same), &spec(same)),
            ployz_core::SpecChange::UpToDate
        );
    }
}

/// One service that uses every part of lowering, whole, so a split of the function cannot
/// change what any part contributes.
fn everything() -> Value {
    let volume = "00000000-0000-4000-8000-000000000002";
    let managed = "00000000-0000-4000-8000-000000000003";
    let config = json!({"version":2,"privateDns":"api",
        "source":{"version":1,"type":"image","image":"registry.test/api:1","credentials":{"type":"none"}},
        "startCommand":"serve --port 80","preDeployCommand":"migrate","preDeployTimeout":1800,
        "healthcheck":{"type":"command","command":"pg_isready","timeoutSeconds":90},
        "restartPolicy":"on-failure","maxRetries":4,"cpuLimit":0.5,"memLimit":2,"replicas":3,
        "updateOrder":"start-first",
        "routes":[
            {"id":"00000000-0000-4000-8000-000000000001","hostname":"app.example.com","targetPort":8080},
            {"id":"00000000-0000-4000-8000-000000000004","hostname":"www.example.com","targetPort":null}
        ],
        "mounts":[
            {"volumeResourceId":volume,"volumeName":"Cache","mountPath":"/cache"},
            {"volumeResourceId":managed,"volumeName":"data","mountPath":"/data"},
            {"volumeResourceId":"00000000-0000-4000-8000-000000000005","volumeName":"gone","mountPath":"/gone"}
        ],
        "configs":[{"configResourceId":"cfg-app","configName":"app","mountDir":"/etc/app"}]
    });
    json!({
        "namespace":"production",
        "snapshots":[
            {"serviceId":"11111111-1111-4111-8111-111111111111","config":config,
             "resolvedEnv":{"TOKEN":"t","PORT":"8080"},"setupCommands":["seed","warm"]},
            {"config":{"version":2,"privateDns":"idle","source":{"version":1,"type":"empty","rootDir":"/"},
                "healthcheck":{"type":"none"},"restartPolicy":"on-failure"}}
        ],
        "volumes":[
            {"volumeResourceId":volume,"storage":{"kind":"docker"},"deployed":true},
            {"volumeResourceId":managed,"storage":{"kind":"provisioned","maximumBytes":1_073_741_824}}
        ],
        "configs":[{"configResourceId":"cfg-app","name":"app","references":[],
            "files":{"app.conf":{"content":"x=1","mode":"0444","uid":0,"gid":0}}}]
    })
}

#[test]
fn lowering_one_service_with_every_part_keeps_its_whole_intent() {
    let intent = lowered(everything()).unwrap();
    assert_eq!(
        intent,
        serde_json::from_str::<Value>(include_str!("config_lowering_everything.json")).unwrap()
    );
}

/// A service with a fault in each part: the first part in lowering order is the one named,
/// and with each fault removed the next one is.
#[test]
fn lowering_names_the_first_faulty_part_in_lowering_order() {
    type Fault = (&'static str, &'static str, fn(&mut Value));
    let faults: [Fault; 9] = [
        (
            "env",
            "A sealed value needs the Deploy's Environment",
            |v| {
                v["snapshots"][0]["resolvedEnv"]["S"] = json!({
                "sealed":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+Pw==",
                "scope":"shared","key":"S"});
            },
        ),
        (
            "routes",
            "Expected a target port or PORT variable from 1–65535",
            |v| {
                v["snapshots"][0]["resolvedEnv"]["PORT"] = json!("bad");
                v["snapshots"][0]["config"]["routes"][1]["targetPort"] = Value::Null;
            },
        ),
        (
            "replicas",
            "Runtime deployment requires 1–50 replicas",
            |v| {
                v["snapshots"][0]["replicas"] = json!(0);
            },
        ),
        ("cpuLimit", "CPU limit is below one nanocpu", |v| {
            v["snapshots"][0]["config"]["cpuLimit"] = json!(1e-12);
        }),
        ("memLimit", "Memory limit is below one byte", |v| {
            v["snapshots"][0]["config"]["memLimit"] = json!(1e-12);
        }),
        (
            "managedHostnames",
            "Expand managed hostnames into explicit routes before deploying",
            |v| {
                v["snapshots"][0]["config"]["managedHostnames"] =
                    json!([{"prefix":"api-production","targetPort":null}]);
            },
        ),
        (
            "setupCommands",
            "Expected a non-empty value within the length limit",
            |v| {
                v["snapshots"][0]["setupCommands"] = json!(["x".repeat(2001)]);
            },
        ),
        (
            "startCommand",
            "Start command has an unclosed quote or a stray parenthesis",
            |v| {
                v["snapshots"][0]["config"]["startCommand"] = json!("serve 'unclosed");
            },
        ),
        (
            "mounts",
            "A volume cannot mount at the container root /",
            |v| {
                v["snapshots"][0]["config"]["mounts"][0]["mountPath"] = json!("/");
            },
        ),
    ];
    for first in 0..faults.len() {
        let mut input = everything();
        for (_, _, fault) in &faults[first..] {
            fault(&mut input);
        }
        let error = lowered(input).unwrap_err();
        let (path, message, _) = faults[first];
        assert_eq!(
            (error.path.as_str(), error.message.as_str()),
            (path, message)
        );
    }

    let mut input = everything();
    input["snapshots"][0]["config"]["routes"] = json!([]);
    input["snapshots"][0]["config"]["healthcheck"] =
        json!({"type":"http","path":"/health","timeoutSeconds":10});
    input["snapshots"][0]["resolvedEnv"]["PORT"] = json!("bad");
    input["snapshots"][0]["replicas"] = json!(0);
    let error = lowered(input).unwrap_err();
    assert_eq!(
        (error.path.as_str(), error.message.as_str()),
        (
            "healthcheck",
            "Expected a target port or PORT variable from 1–65535"
        )
    );
}

#[test]
fn a_build_input_keeps_one_service_and_drops_configs_removals_and_selection() {
    use ployz_core::ServiceName;
    use ployz_core::config::{BuildMethod, LowerDeploymentInput};
    let input: LowerDeploymentInput = serde_json::from_value(json!({
        "namespace": "production",
        "snapshots": [
            {"config": {"privateDns": "web"}, "resolvedEnv": {}},
            {"config": {"privateDns": "api"}, "resolvedEnv": {}},
        ],
        "configs": [{"configResourceId": "cfg", "name": "sentry",
            "files": {"config.yml": {"content": "dsn", "mode": "0444", "uid": 0, "gid": 0}}}],
        "selected": [{"name": "web"}, {"name": "old"}],
        "removals": ["old"],
    }))
    .unwrap();
    let web = ServiceName::parse("web").unwrap();
    let mut narrowed = serde_json::to_value(input.narrowed_to(&web)).unwrap();
    assert_eq!(narrowed["selected"], json!([]));
    assert_eq!(narrowed["snapshots"].as_array().unwrap().len(), 1);
    for key in ["configs", "removals"] {
        assert!(narrowed.get(key).is_none(), "{key}");
    }

    let mut snapshot: LowerDeploymentInput = serde_json::from_value(narrowed.take()).unwrap();
    let snapshot = &mut snapshot.snapshots[0];
    snapshot.build_with(BuildMethod::Railpack, &web);
    assert_eq!(snapshot.built_with, Some(BuildMethod::Railpack));
    assert_eq!(
        snapshot.config["source"],
        json!({"type": "image", "version": 1,
            "image": ployz_core::pending_image(&web), "credentials": {"type": "none"}})
    );
}
