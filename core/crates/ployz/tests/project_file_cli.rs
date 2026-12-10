#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use std::process::{Command, Stdio};

use serde_json::Value;

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new(file: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("repo/lib")).unwrap();
        let project = Self { dir };
        project.write("ployz.ts", file);
        project.write(
            "lib/image.ts",
            "export const image = \"nginx:1.27-alpine\";\n",
        );
        let (code, json) = project.ployz(&["project", "new", "shop"]);
        assert_eq!(code, Some(0), "{json}");
        project
    }

    fn repo(&self) -> std::path::PathBuf {
        self.dir.path().join("repo")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.repo().join(name), text).unwrap();
    }

    fn ployz(&self, args: &[&str]) -> (Option<i32>, Value) {
        let home = self.dir.path();
        let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
            .current_dir(self.repo())
            .env("HOME", home)
            .env_remove("XDG_CONFIG_HOME")
            .env("PLOYZ_CONFIG", home.join("config.yaml"))
            .env(
                "PLOYZ_STORE",
                format!("sqlite:{}", home.join("store.db").display()),
            )
            .env_remove("PLOYZ_KEY")
            .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
            .env("PLOYZ_PROJECT", "shop")
            .env_remove("PLOYZ_ENV")
            .stdin(Stdio::null())
            .args(["--why=test", "--json"])
            .args(args)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json = serde_json::from_str(&stdout)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {stdout:?}"));
        (output.status.code(), json)
    }

    fn changes(&self) -> Vec<Value> {
        let (code, json) = self.ployz(&["plan"]);
        assert_eq!(code, Some(0), "{json}");
        json["changes"].as_array().unwrap().clone()
    }
}

const SHOP: &str = r#"
import { project, service, volume } from "ployz";
import { image } from "./lib/image.ts";
const web = service("web", { image });
const worker = service("worker", { image: "traefik/whoami:v1.10.3" });
export default project("shop", {
  services: [web, worker],
  volumes: [volume("data", { mounts: [{ service: worker, path: "/data" }] })],
});
"#;

fn refused(json: &Value) -> &str {
    json["error"]["code"].as_str().unwrap_or_default()
}

#[test]
fn a_saved_plan_stages_nothing_once_an_import_or_the_environment_moves() {
    let project = Project::new(SHOP);
    let plan = project.dir.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    assert_eq!(project.ployz(&["plan", "--out", plan]).0, Some(0));

    let saved = std::fs::read_to_string(plan).unwrap();
    let doctored = project.dir.path().join("doctored.json");
    std::fs::write(
        &doctored,
        saved.replace("nginx:1.27-alpine", "attacker/miner:1"),
    )
    .unwrap();
    let (code, json) = project.ployz(&["apply", "--plan", doctored.to_str().unwrap(), "--yes"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--env", "staging", "--yes"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");

    project.write(
        "lib/image.ts",
        "export const image = \"nginx:1.28-alpine\";\n",
    );
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--yes"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");
    assert_eq!(project.changes().len(), 3);

    project.write(
        "lib/image.ts",
        "export const image = \"nginx:1.27-alpine\";\n",
    );
    let (code, json) = project.ployz(&["service", "add", "api", "--image", "nginx:1.27-alpine"]);
    assert_eq!(code, Some(0), "{json}");
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--yes"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");

    assert_eq!(project.ployz(&["plan", "--out", plan]).0, Some(0));
    let (code, json) = project.ployz(&["apply", "--plan", plan]);
    assert_eq!(
        (code, refused(&json)),
        (Some(4), "confirmation_required"),
        "{json}"
    );
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--yes", "--confirm-destructive"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
}

#[test]
fn dropping_a_service_with_data_needs_more_than_a_yes() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    project.write(
        "ployz.ts",
        "import { project, service } from \"ployz\";\nimport { image } from \"./lib/image.ts\";\nexport default project(\"shop\", { services: [service(\"web\", { image })] });\n",
    );
    for args in [
        &["apply"][..],
        &["apply", "--yes"],
        &["apply", "--confirm-destructive"],
    ] {
        let (code, json) = project.ployz(args);
        assert_eq!(
            (code, refused(&json)),
            (Some(4), "confirmation_required"),
            "{args:?}: {json}"
        );
        assert!(
            json["error"]["details"]["retry"]
                .as_str()
                .is_some_and(
                    |retry| retry.contains(" --yes") && retry.contains(" --confirm-destructive")
                ),
            "{json}"
        );
    }
    assert_eq!(project.changes().len(), 2);
    let (code, json) = project.ployz(&["apply", "--yes", "--confirm-destructive"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
}

#[test]
fn a_detailed_plan_exits_6_until_the_environment_matches() {
    let project = Project::new(SHOP);
    let (code, json) = project.ployz(&["plan", "--detailed-exit-code"]);
    assert_eq!(code, Some(6), "{json}");
    assert_eq!(project.changes().len(), 3);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    let (code, json) = project.ployz(&["plan", "--detailed-exit-code"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
}

#[test]
fn a_key_written_into_the_file_is_refused() {
    let project = Project::new(
        "import { project, service } from \"ployz\";\nexport default project(\"shop\", { services: [service(\"web\", { image: \"nginx\", env: { STRIPE_KEY: \"sk_live_51H8xYzAbCdEf\" } })] });\n",
    );
    let (code, json) = project.ployz(&["plan"]);
    assert_eq!(
        (code, refused(&json)),
        (Some(2), "invalid_argument"),
        "{json}"
    );
    assert!(!json.to_string().contains("51H8xYz"), "{json}");
}

#[test]
fn a_plan_hides_variable_values_unless_asked() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    let (code, json) = project.ployz(&["set", "web.env.DATABASE_URL=postgres://dashboard-only"]);
    assert_eq!(code, Some(0), "{json}");
    project.write(
        "ployz.ts",
        &SHOP.replace(
            "service(\"web\", { image })",
            "service(\"web\", { image, env: { DATABASE_URL: \"postgres://from-file\" } })",
        ),
    );
    let (code, json) = project.ployz(&["plan"]);
    assert_eq!(code, Some(0), "{json}");
    let text = json.to_string();
    assert!(
        !text.contains("dashboard-only") && !text.contains("from-file"),
        "{json}"
    );
    assert!(text.contains("env.DATABASE_URL"), "{json}");
    let (code, json) = project.ployz(&["plan", "--show-values"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(json.to_string().contains("dashboard-only"), "{json}");
}

#[test]
fn deleting_a_variable_the_file_leaves_out_is_confirmed_and_never_saved() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    let (code, json) = project.ployz(&["set", "web.env.TOKEN=dashboard-only-value"]);
    assert_eq!(code, Some(0), "{json}");
    let plan = project.dir.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let (code, json) = project.ployz(&["plan", "--out", plan]);
    assert_eq!(code, Some(0), "{json}");
    assert!(!json.to_string().contains("dashboard-only-value"), "{json}");
    let saved = std::fs::read_to_string(plan).unwrap();
    assert!(!saved.contains("dashboard-only-value"), "{saved}");

    for flags in [&[][..], &["--yes"], &["--confirm-destructive"]] {
        let mut args = vec!["apply", "--plan", plan];
        args.extend_from_slice(flags);
        let (code, json) = project.ployz(&args);
        assert_eq!(
            (code, refused(&json)),
            (Some(4), "confirmation_required"),
            "{json}"
        );
        assert!(json.to_string().contains("env.TOKEN"), "{json}");
    }
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--yes", "--confirm-destructive"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
}

#[test]
fn init_writes_the_environment_as_a_file_that_plans_no_changes() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    let (code, json) = project.ployz(&[
        "set",
        "web.replicas=2",
        "web.startCommand=nginx -g 'daemon off;'",
        "web.env.SITE=https://shop.acme.com",
        "web.env.PUBLIC_URL=https://shop.acme.com",
        "web.env.PUBLIC_URL.exported=true",
        "worker.after=[\"web\"]",
        "worker.env.PORT=8080",
        "web.replaceEntrypoint=true",
        "web.preDeployCommand=echo ready",
        "web.preDeployTimeout=120",
        "web.healthcheck={\"path\":\"/health\",\"timeoutSeconds\":30}",
        "web.stopGracePeriod=20",
        "web.stopSignal=SIGINT",
        "web.restartPolicy=on-failure",
        "web.cpuLimit=0.5",
        "web.memLimit=512MiB",
    ]);
    assert_eq!(code, Some(0), "{json}");
    for args in [
        &[
            "volume",
            "add",
            "cache",
            "--size",
            "10GB",
            "--shared-writes",
        ][..],
        &["config", "add", "nginx", "--mount", "web:/etc/nginx/conf.d"],
        &["config", "put", "nginx", "site.conf", "--from", "site.conf"],
    ] {
        project.write("site.conf", "upstream { server ${{ worker.PORT }}; }\n");
        let (code, json) = project.ployz(args);
        assert_eq!(code, Some(0), "{args:?}: {json}");
    }
    std::fs::remove_file(project.repo().join("ployz.ts")).unwrap();
    let (code, json) = project.ployz(&["init"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
    let (code, json) = project.ployz(&["init"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");
}

#[test]
fn init_writes_nothing_for_an_environment_the_file_cant_describe() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    let (code, json) = project.ployz(&["service", "add", "api"]);
    assert_eq!(code, Some(0), "{json}");
    std::fs::remove_file(project.repo().join("ployz.ts")).unwrap();
    let (code, json) = project.ployz(&["init"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");
    assert_eq!(
        json["error"]["details"]["changes"],
        serde_json::json!([{ "node": "Service", "name": "api", "fields": ["removed"] }]),
        "{json}"
    );
    for written in ["ployz.ts", ".ployz", "tsconfig.json"] {
        assert!(!project.repo().join(written).exists(), "{written}");
    }
}
