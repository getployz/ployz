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
    let (code, json) = project.ployz(&["apply", "--plan", plan, "--yes"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
}

#[test]
fn dropping_a_service_with_data_needs_a_yes() {
    let project = Project::new(SHOP);
    assert_eq!(project.ployz(&["apply"]).0, Some(0));
    project.write(
        "ployz.ts",
        "import { project, service } from \"ployz\";\nimport { image } from \"./lib/image.ts\";\nexport default project(\"shop\", { services: [service(\"web\", { image })] });\n",
    );
    let (code, json) = project.ployz(&["apply"]);
    assert_eq!(
        (code, refused(&json)),
        (Some(4), "confirmation_required"),
        "{json}"
    );
    assert_eq!(project.changes().len(), 2);
    let (code, json) = project.ployz(&["apply", "--yes"]);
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
    ]);
    assert_eq!(code, Some(0), "{json}");
    std::fs::remove_file(project.repo().join("ployz.ts")).unwrap();
    let (code, json) = project.ployz(&["init"]);
    assert_eq!(code, Some(0), "{json}");
    assert!(project.changes().is_empty());
    let (code, json) = project.ployz(&["init"]);
    assert_eq!((code, refused(&json)), (Some(1), "conflict"), "{json}");
}

#[test]
fn a_plan_an_agent_runs_through_mcp_never_acts_as_the_person() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("ployz.ts"),
        "import { project, service } from \"ployz\";\nexport default project(\"shop\", { services: [service(\"web\", { image: \"nginx:1.27-alpine\" })] });\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
        .current_dir(home.path())
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env("PLOYZ_CONFIG", home.path().join("config.yaml"))
        .env_remove("PLOYZ_STORE")
        .env_remove("PLOYZ_LOGIN")
        .env("PLOYZ_KEY", " ")
        .env("PLOYZ_MCP_CALL", "1")
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .stdin(Stdio::null())
        .args(["--why=test", "--json", "plan", "--project", "shop"])
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        json["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no agent login")),
        "{json}"
    );
}
