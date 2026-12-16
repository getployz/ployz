#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use std::collections::BTreeMap;
use std::path::Path;

use ployz_project::{EvalError, Evaluation, Modules, evaluate};
use serde_json::{Value, json};

fn run(dir: &Path, env: &str) -> Result<Value, EvalError> {
    evaluate(&Evaluation {
        modules: &Modules::read(dir, Path::new("ployz.ts"))?,
        env: json!({ "name": env }),
        catalog: BTreeMap::new(),
    })
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, source) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    dir
}

const SHOP: &str = r#"
import { project, service, domain, secret, ref, env } from "ployz";
import { start } from "./lib/start.ts";

const web = service("web", {
  repo: "acme/shop",
  branch: "main",
  root: "apps/web",
  build: { command: "pnpm build" },
  start: start("web"),
  healthcheck: { path: "/api/health" },
  replicas: env.name === "production" ? 3 : 1,
  domains: [domain.generated(), domain("shop.acme.com", { only: "production" })],
  env: {
    AUTH_SECRET: secret.generate(32),
    STRIPE_KEY: secret.elsewhere(),
    SITE: "https://shop.acme.com",
    WORKER: ref("worker", "URL"),
  },
});

const worker = service("worker", { image: "acme/worker:1", healthcheck: { command: "true" } });

export default project("shop", { services: [web, worker] });
"#;

#[test]
fn a_project_evaluates_to_its_spec_for_each_environment() {
    let dir = project(&[
        ("ployz.ts", SHOP),
        (
            "lib/start.ts",
            "export const start = (name: string): string => `pnpm start:${name}`;\n",
        ),
    ]);
    let staging = run(dir.path(), "staging").unwrap();
    let web = &staging["services"][0];
    assert_eq!(
        web["source"],
        json!({ "kind": "repository", "repository": "acme/shop", "branch": "main", "rootDir": "apps/web" })
    );
    assert_eq!(web["startCommand"], json!("pnpm start:web"));
    assert_eq!(web["replicas"], json!(1));
    assert_eq!(web["domains"], json!([]));
    assert_eq!(web["public"], json!({}));
    assert_eq!(
        web["env"]["AUTH_SECRET"],
        json!({ "value": "${{ secret(32, \"a-zA-Z0-9\") }}" })
    );
    assert_eq!(
        web["env"]["STRIPE_KEY"],
        json!({ "value": "${{ inputs.web__STRIPE_KEY }}" })
    );
    assert_eq!(staging["inputs"][0]["key"], json!("web__STRIPE_KEY"));
    assert_eq!(staging["requires"], json!(["repository"]));

    let production = run(dir.path(), "production").unwrap();
    assert_eq!(production["services"][0]["replicas"], json!(3));
    assert_eq!(
        production["services"][0]["domains"],
        json!([{ "hostname": "shop.acme.com" }])
    );
    assert_eq!(production["requires"], json!(["domains", "repository"]));
}

#[test]
fn a_uuid_a_health_port_and_a_long_health_timeout_are_required() {
    let dir = project(&[(
        "ployz.ts",
        r#"
import { project, service } from "ployz";
const relay = service("relay", {
  image: "acme/relay:1",
  healthcheck: { path: "/up", port: 9000, timeoutSeconds: 600 },
  env: { RELAY_ID: " ${{uuid( )}} ", NOTE: "id-${{ uuid }}" },
});
const short = service("short", { image: "acme/short:1", healthcheck: { command: "true", timeoutSeconds: 300 } });
export default project("relay", { services: [relay, short] });
"#,
    )]);
    let spec = run(dir.path(), "staging").unwrap();
    assert_eq!(
        spec["requires"],
        json!(["healthcheck_port", "long_healthcheck", "uuid"])
    );
}

#[test]
fn an_import_outside_the_repository_is_refused() {
    let dir = project(&[(
        "ployz.ts",
        "import x from \"../../etc/passwd\";\nexport default x;\n",
    )]);
    let error = run(dir.path(), "staging").unwrap_err();
    assert!(error.to_string().contains("can import only"), "{error}");
    let dir = project(&[(
        "ployz.ts",
        "import x from \"node:fs\";\nexport default x;\n",
    )]);
    let error = run(dir.path(), "staging").unwrap_err();
    assert!(error.to_string().contains("can import only"), "{error}");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(
        outside.path().join("secret.ts"),
        "export default \"hunter2\";\n",
    )
    .unwrap();
    let dir = project(&[(
        "ployz.ts",
        "import x from \"./linked.ts\";\nexport default x;\n",
    )]);
    std::os::unix::fs::symlink(
        outside.path().join("secret.ts"),
        dir.path().join("linked.ts"),
    )
    .unwrap();
    let error = run(dir.path(), "staging").unwrap_err();
    assert!(error.to_string().contains("can import only"), "{error}");
}

#[test]
fn a_throw_names_the_file_line_and_a_loop_is_stopped() {
    let dir = project(&[(
        "ployz.ts",
        "type T = { a: number };\n\nconst t: T = { a: 1 };\nthrow new Error(`bad ${t.a}`);\n",
    )]);
    let error = run(dir.path(), "staging").unwrap_err().to_string();
    assert!(error.starts_with("bad 1"), "{error}");
    assert!(error.contains("ployz.ts:4"), "{error}");

    let dir = project(&[("ployz.ts", "while (true) {}\n")]);
    assert!(matches!(
        run(dir.path(), "staging"),
        Err(EvalError::TooLong)
    ));
}

#[test]
fn the_same_file_gives_the_same_spec_everywhere() {
    let dir = project(&[(
        "ployz.ts",
        "export default { random: typeof Math.random, date: typeof Date };\n",
    )]);
    assert_eq!(
        run(dir.path(), "staging").unwrap(),
        json!({ "random": "undefined", "date": "undefined" })
    );
}

#[test]
fn modules_carry_their_uses_and_a_digest_of_every_import() {
    let dir = project(&[
        (
            "ployz.ts",
            "import { use } from \"ployz\";\nimport {\n  db,\n} from \"./db.ts\";\n// use(\"mysql@1\")\nconst cache = use (\n  \"redis@1\",\n);\n",
        ),
        (
            "db.ts",
            "import { use } from \"ployz\";\nexport const db = use('postgres@2');\n",
        ),
    ]);
    let modules = Modules::read(dir.path(), Path::new("ployz.ts")).unwrap();
    assert_eq!(
        modules.uses().into_iter().collect::<Vec<_>>(),
        ["postgres@2", "redis@1"]
    );
    std::fs::write(
        dir.path().join("db.ts"),
        "import { use } from \"ployz\";\nexport const db = use('postgres@3');\n",
    )
    .unwrap();
    let edited = Modules::read(dir.path(), Path::new("ployz.ts")).unwrap();
    assert_ne!(modules.digest(), edited.digest());
}
