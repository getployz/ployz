"use strict";

// Every agent tool, driven through the addon the way Cloud's sidebar drives it: Store
// asks and writes go to a real Store, Cloud asks and acts get canned answers. The
// Store and the answers carry numbers past u32, which napi hands over as floats.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const addon = process.env.PLOYZ_SDK_ADDON;
const pkg = process.env.PLOYZ_SDK_PACKAGE;
if (!addon || !pkg) {
  throw new Error("Agent sweep is missing environment");
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ployz-sdk-sweep-"));
fs.copyFileSync(path.join(pkg, "index.js"), path.join(dir, "index.js"));
fs.copyFileSync(path.join(pkg, "runtime-logs.js"), path.join(dir, "runtime-logs.js"));
fs.copyFileSync(path.join(pkg, "wrap.js"), path.join(dir, "wrap.js"));
require("./place-addon.js")(addon, dir);
const sdk = require(dir);

const ORG = "acme";
const U32_MAX = 4294967295;
const NOW = Math.floor(Date.now() / 1000);
const TB = 3840000000000;
const db1 = { machine: "11111111111111111111111111111111", name: "db-1" };
const db2 = { machine: "22222222222222222222222222222222", name: "db-2" };
const web1 = { machine: "33333333333333333333333333333333", name: "web-1" };
const fresh = { seen_by: "web-1", observed_at: NOW, read_at: NOW, age_seconds: 0, from: "server", unanswered: [] };

const cloudAnswers = {
  github_connection: () => ({ connected: true, repositories: ["acme/api"], connect_at: "https://github.com/apps/ployz/installations/new" }),
  deploy_decision: () => ({ decision: "allow", reason: "This deploy is allowed.", rule: "change:default (built-in)" }),
  github_branches: () => ({ default_branch: "main", branches: ["main", "feature"] }),
  github_tree: (q) => ({ repository: q.repository, ref: "main", paths: ["src/main.rs", "src/lib.rs"], truncated: false }),
  github_file: (q) => ({ repository: q.repository, ref: "main", path: q.path, size: 5 * U32_MAX, content: "fn main() {}\n" }),
  servers: () => ({
    servers: [db1, db2, web1].map((server) => ({
      ...server,
      state: "online",
      release: "0.2.3",
      upgrade: null,
      draining: false,
      disk: { used_bytes: 2 * U32_MAX, total_bytes: TB },
      namespaces: server.name === "web-1" ? ["shop-old"] : [],
      settings: { accepts_builds: true, accepts_services: true, accepts_ingress: true, build_concurrency: 1, build_concurrency_automatic: true, pool: null, public_ip: null, storage: null },
    })),
    seen: fresh,
  }),
  containers: (q) => ({
    containers: [{ server: "web-1", service: q.service ?? "web", state: "running", exit_code: null, health: "healthy", restarts: 0, image: "nginx:1.27", deployment: null }],
    servers: ["web-1"],
    seen: fresh,
  }),
  logs: () => ({ servers: [{ server: "web-1", text: { status: "withheld", why: "no_lines" } }], seen: fresh }),
  server_logs: () => ({ servers: [{ server: "web-1", text: { status: "shown", lines: ["started\n"], cut: false, redacted: 0 } }], seen: fresh, notes: [] }),
  metrics: () => ({
    since: NOW - 3600,
    until: NOW,
    metrics: [{ metric: "CPU", now: "0.25 vCPU", avg: "0.20 vCPU", peak: "0.90 vCPU" }],
    oom_kills: 1,
    exits: 0,
    restarts: 0,
    events: [{ at: NOW - 60, server: "web-1", namespace: "shop-old", service: "web", deployment: null, kind: "oom" }],
    notes: [],
    seen: fresh,
  }),
  copies: () => ({
    volumes: [{ volume: "pgdata", writer: db1, mirror: { server: db2, synced_at: NOW }, mirrors: [{ server: db2, state: "Live", newest_at: NOW }] }],
    seen: fresh,
  }),
  snapshots: () => ({ server: "db-1", snapshots: [{ snapshot: "manual-0193f0c2", kind: "manual", taken_at: NOW, used_bytes: 2 * U32_MAX }] }),
  operations: () => ({ operations: [operation("mirror")] }),
};

function operation(run) {
  return { attempt: "0198c6a0-0000-7000-8000-000000000001", run, state: "done", requested_at: NOW - 60, ended_at: NOW, reason: null, servers: [], kept: [], unanswered: [] };
}

function refusalOf(error) {
  if (!(error instanceof sdk.RpcError)) throw error;
  return { code: error.code, message: error.message, details: error.details ?? null };
}

// `out` counts numbers past u32 the addon returned, `in` those JavaScript sent it.
const seen = { past: { in: 0, out: 0 }, unsafe: [] };
function walk(value, where, side) {
  if (typeof value === "number") {
    if (Number.isInteger(value) && !Number.isSafeInteger(value)) seen.unsafe.push(where);
    if (value > U32_MAX) seen.past[side] += 1;
  } else if (Array.isArray(value)) {
    value.forEach((item, i) => walk(item, `${where}[${i}]`, side));
  } else if (value !== null && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) walk(item, `${where}.${key}`, side);
  }
}

const publishedAnswers = {
  server_upgrade_policy_show: () => ({ channel: "stable", automatic: false }),
  server_upgrade_policy_set: (input) => ({ channel: "stable", automatic: false, ...input }),
};

function published(run) {
  const answer = publishedAnswers[run.command];
  if (!answer) throw new Error(`no canned answer for published command ${run.command}`);
  return { value: answer(run.input) };
}

const CATALOG = path.resolve(__dirname, "../../../../templates/fixture");
const catalogFile = (file) => JSON.parse(fs.readFileSync(path.join(CATALOG, file), "utf8"));

function catalogAnswer(query) {
  const index = catalogFile("index.json");
  if (query.query === "index") return index;
  const entry = index.templates.find((template) => template.id === query.id);
  if (!entry) throw new Error(`no fixture template ${query.id}`);
  return catalogFile(`templates/${entry.id}/${entry.version}.json`);
}

async function answerAsk(store, ask) {
  if (ask.at === "command") return published(ask.ask);
  if (ask.at === "catalog") return { value: catalogAnswer(ask.ask) };
  if (ask.at === "cloud") {
    const answer = cloudAnswers[ask.ask.query];
    if (!answer) throw new Error(`no canned answer for Cloud ask ${ask.ask.query}`);
    return { value: answer(ask.ask) };
  }
  try {
    return { value: await store.read(ORG, ask.ask, TRUSTED) };
  } catch (error) {
    return { error: refusalOf(error) };
  }
}

async function answerWrite(store, write) {
  if (write.at === "act") return { value: operation(write.write.action.action) };
  if (write.at === "command") return published(write.write);
  try {
    return { value: await store.write(ORG, write.write, TRUSTED, "Sweep Member") };
  } catch (error) {
    return { error: refusalOf(error) };
  }
}

const TRUSTED = {
  repositories: [{
    repository: "acme/api",
    repository_id: 5 * U32_MAX,
    access: { type: "github-installation", installationId: 3 * U32_MAX },
    default_branch: "main",
    branches: ["main", "feature"],
  }],
  domains: { cluster_domain: { name: "acme.ployz.app", status: { kind: "ready" } }, certificates: null, ingress_addresses: [], lookups: [] },
  servers: 3,
  approval: "not_required",
  // A named caller holds what Cloud sends; the sweep's member is an owner.
  permissions: [
    "org:read", "org:settings", "org:billing", "org:delete", "members:read", "members:manage", "tokens:create", "tokens:manage",
    "agents:manage", "github:connect", "approvals:answer", "audit:read", "project:read", "project:create", "project:edit",
    "project:delete", "environment:create", "environment:delete", "environments:approvals", "trash:delete", "changes:stage", "changes:deploy",
    "changes:destroy", "changes:merge", "services:control", "variables:read", "logs:read", "metrics:read", "volumes:read",
    "volumes:delete-copy", "servers:read", "servers:add", "servers:operate", "servers:remove", "servers:shell",
  ],
};

async function call(store, tool, input, key) {
  let turn = sdk.agentStart(tool, input, { project: "shop", environment: null, store: { at: "cloud", organization: ORG } }, key, []);
  for (;;) {
    walk(turn, `${tool}.turn`, "out");
    const { step, state } = turn;
    if (step.step === "done") return step.result;
    const answers =
      step.step === "write"
        ? [await answerWrite(store, step.write)]
        : await Promise.all((step.step === "read" ? step.asks : step.then).map((ask) => answerAsk(store, ask)));
    walk(answers, `${tool}.answers`, "in");
    turn = sdk.agentResume(state, answers);
  }
}

const FIXTURES = [
  ["environment_show", {}],
  ["docs", { query: "add a custom domain" }],
  ["docs", { query: "services/domain.md" }, "not_found"],
  ["project_create", { name: "docs", request_key: "project-docs-0001" }],
  ["project_rename", { project: "docs", to: "handbook" }],
  ["service_add", { name: "web", image: "nginx:1.27" }],
  ["service_add", { name: "db", image: "postgres:17" }],
  ["service_add", { name: "api", repository: "acme/api" }],
  ["volume_add", { name: "pgdata", size: "10GiB", service: "db", path: "/var/lib/postgresql/data" }],
  ["volume_update", { volume: "pgdata", shared_writes: true }],
  ["config_write", { config: "nginx", files: { "nginx.conf": "events {}" }, service: "web", path: "/etc/nginx" }],
  ["config_rename", { config: "nginx", to: "proxy" }],
  ["domain_set", { service: "web", hostname: "app.example.com" }],
  ["domain_set", { service: "web", prefix: "shop" }],
  ["domain_set", { domain: "shop", prefix: "store" }],
  ["domain_check", { domain: "store" }],
  ["service_show", { service: "web" }],
  ["service_update", { service: "web", set: { image: "nginx:1.28" } }],
  ["review", {}],
  ["deploy", { skip_deploy: true }],
  ["history", { revision: 1 }],
  ["history", { revision: 1, undo: true }, "conflict"],
  ["deploy", { message: "first", request_key: "deploy-shop-0001" }],
  ["deployment_show", {}],
  ["deployment_show", { deployment: 2 * U32_MAX }, "not_found"],
  ["deployment_list", {}],
  ["deployment_start", {}],
  ["deployment_start", { deployment: 2 * U32_MAX }, "not_found"],
  ["deployment_cancel", {}],
  ["preview", {}],
  ["deploy", { retry: 1, request_key: "retry-shop-0001" }],
  ["deploy", { retry: 2 * U32_MAX, request_key: "retry-shop-0002" }, "not_found"],
  ["environment_create", { name: "staging", from: "production", request_key: "env-staging-0001" }],
  ["environment_setup", { region: "fsn" }],
  ["environment_setup", {}],
  ["github", { repository: "acme/api", path: "src" }],
  ["github", {}],
  ["server_show", { server: "web-1" }],
  ["server_add", { region: "sydney" }],
  ["region_list", {}],
  ["region_rename", { region: "default", name: "Falkenstein" }],
  ["logs", { server: "web-1", process: "docker" }],
  ["metrics", { server: "web-1" }],
  ["service_show", {}],
  ["logs", { service: "web" }, "not_found"],
  ["metrics", { service: "web", deployment: 1 }],
  ["volume_show", { volume: "pgdata" }],
  ["service_action", { service: "web", action: "restart", request_key: "restart-web-0001" }, "not_found"],
  ["service_action", { service: "web", action: "start", request_key: "start-web-0001" }, "not_found"],
  ["service_action", { service: "web", action: "stop", request_key: "stop-web-0001" }, "not_found"],
  ["server_set", { server: "web-1", accepts_ingress: false, build_concurrency: "2" }],
  ["server_set", { release_channel: "beta" }],
  ["server_drain", { server: "web-1", wait_seconds: 0 }],
  ["server_upgrade", { server: "web-1", wait_seconds: 0 }],
  ["server_clean", { leftover: "shop-old" }],
  ["volume_mirror", { volume: "pgdata", server: "db-2", wait_seconds: 0 }],
  ["volume_move", { volume: "pgdata", to: "db-2", wait_seconds: 0 }],
  ["volume_mirror", { volume: "pgdata", remove: true }],
  ["volume_release", { volume: "pgdata", wait_seconds: 0 }],
  ["volume_backup", { volume: "pgdata" }],
  ["volume_restore", { volume: "pgdata", from: "db-2", wait_seconds: 0 }],
  ["volume_restore", { volume: "pgdata", snapshot: "manual-0193f0c2" }],
  ["volume_update", { volume: "pgdata", size: "20GiB" }],
  ["config_remove", { config: "proxy", file: "nginx.conf" }],
  ["domain_remove", { domain: "store" }],
  ["service_rename", { service: "web", to: "www" }],
  ["volume_remove", { volume: "pgdata" }],
  ["service_remove", { service: "db" }],
  ["history", { revision: 1 }, "confirmation_required"],
  ["template_list", {}],
  ["template_show", { template: "n8n" }],
  ["template_install", { template: "n8n" }, "conflict"],
  ["discard", {}],
  ["server_remove", { server: "web-1" }],
  ["server_remove", { server: "web-1", forget: true }],
  ["environment_remove", { environment: "production", wait_seconds: 0 }, "unsupported"],
  ["project_remove", { project: "handbook", wait_seconds: 0 }],
];

const INTERNAL = /unknown shape|came back short|did not encode/;

(async () => {
  const catalog = sdk.agentTools([]).tools.map((tool) => tool.name);
  const named = new Set(FIXTURES.map(([tool]) => tool));
  const missing = catalog.filter((tool) => !named.has(tool));
  const stray = [...named].filter((tool) => !catalog.includes(tool));
  if (missing.length > 0 || stray.length > 0) {
    throw new Error(`every catalog tool needs a fixture: missing ${missing.join(", ") || "none"}, unknown ${stray.join(", ") || "none"}`);
  }

  const store = await sdk.openConfigStore(`sqlite:${path.join(dir, "store.db")}`, "a sealing secret long enough for tests");
  await store.write(ORG, {
    command: "create_project",
    id: "00000000-0000-4000-8000-000000000001",
    name: "shop",
    default_environment: "00000000-0000-4000-8000-000000000002",
  });

  const failed = [];
  const report = [];
  for (const [i, [tool, input, expected = null]] of FIXTURES.entries()) {
    const result = await call(store, tool, input, `sweep-${i}`);
    const refusal = result.ok ? null : result.refusal;
    const got = refusal === null ? null : refusal.code;
    const internal = refusal !== null && (got === "internal" || INTERNAL.test(refusal.message));
    const pass = !internal && got === expected;
    if (!pass) failed.push(`${tool}: expected ${expected ?? "an answer"}, got ${refusal === null ? "an answer" : `${got}: ${refusal.message}`}`);
    report.push(`${pass ? "ok  " : "FAIL"} ${tool} ${refusal === null ? "answered" : `refused ${got}: ${refusal.message}`}`);
  }
  console.log(report.join("\n"));
  console.log(`${catalog.length} tools, ${FIXTURES.length} calls, ${failed.length} failed, ${seen.past.in} numbers past u32 sent in, ${seen.past.out} returned`);
  if (failed.length > 0) throw new Error(`tools did not answer as expected:\n${failed.join("\n")}`);
  if (seen.unsafe.length > 0) throw new Error(`integers past 2^53 crossed JavaScript: ${seen.unsafe.join(", ")}`);
  if (seen.past.in === 0) throw new Error("no number past u32 went into the addon");
  if (seen.past.out === 0) throw new Error("no number past u32 came back from the addon");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
