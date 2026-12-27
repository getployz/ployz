"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
// The browser entry: ployz-core as WASM, the code the dashboard signs with.
const authority = import("../authority.mjs");

const SEALED = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQQ==";
const ruleSpec = (name, plain) => ({
  name,
  mode: { mode: "replicated", replicas: 1 },
  container: {
    image: `ployz-build/${name}`,
    pull_policy: "never",
    environment: { PLAIN: plain, SECRET: { sealed: SEALED, scope: "shared", key: "SECRET" } },
    sealed_identity: {
      organization: "org",
      environment: "11111111-1111-1111-1111-111111111111",
      service: "22222222-2222-2222-2222-222222222222",
    },
  },
  pre_deploy: { command: ["migrate"] },
});
const ruleSource = {
  repository: "Ployz-test/lab-service",
  repository_id: 1450985696,
  owner_id: 278111222,
  branch: "main",
  root_dir: "/",
  build: { buildMethod: "dockerfile", dockerfilePath: "Dockerfile" },
};
// A tap that signs no version, only the rule Services added from GitHub ship under.
const adding = (names) => ({
  cluster: "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
  namespace: "app",
  specs: [],
  operation: "44".repeat(16),
  issued_at: 1000,
  expires_at: 601000,
  rules: {
    held: [],
    machines: ["2".repeat(32), "1".repeat(32)],
    added: names.map((name) => ({ spec: ruleSpec(name, name), source: ruleSource })),
    seed: "03".repeat(16),
  },
});

test("one passkey answer signs the rule beside the versions, naming no particular passkey", async () => {
  const { patchVersions } = await authority;
  const { bundle, rules: [step] } = patchVersions(adding(["web"]));
  assert.equal(JSON.parse(step.body).signer, "passkey");
  assert.deepEqual(step.summary.services.map((service) => service.name), ["web"]);
  assert.deepEqual(Object.keys(step.templates), ["web"]);
  const { createHash } = require("node:crypto");
  assert.deepEqual(JSON.parse(bundle).steps, [{ index: 0, kind: "source", digest: createHash("sha256").update(step.body).digest("hex") }]);
});

test("turning a rule off signs its next generation, and refuses with no rule on", async () => {
  const { autoDeployRuleEndBody, patchVersions } = await authority;
  const { body } = patchVersions(adding(["web"])).rules[0];
  const view = {
    environment: { id: "33333333-3333-3333-3333-333333333333", project: "shop", name: "production", revision: 1 },
    namespace: "app",
    sources: [],
    target: [],
    changed: [],
  };
  const rule = JSON.parse(body).rule;
  const off = JSON.parse(autoDeployRuleEndBody({ ...view, rules: [{ body, signatures: [] }] }, { rule, issued_at: 2000, signer: "passkey" }).body);
  assert.deepEqual([off.generation > JSON.parse(body).generation, off.ended, off.issued_at], [true, true, 2000]);
  assert.throws(() => autoDeployRuleEndBody(view, { rule, issued_at: 2000, signer: "passkey" }), /no automatic deploy rule/);
});

test("a rule over 20 Services drafts in under 20 ms", async () => {
  const { patchVersions } = await authority;
  const asked = adding(Array.from({ length: 20 }, (_, index) => `web${index}`));
  patchVersions(asked);
  const times = Array.from({ length: 21 }, () => {
    const started = process.hrtime.bigint();
    patchVersions(asked);
    return Number(process.hrtime.bigint() - started) / 1e6;
  }).sort((a, b) => a - b);
  const median = times[10];
  console.log(`rule body for 20 Services: median ${median.toFixed(2)} ms, max ${times[20].toFixed(2)} ms`);
  assert.ok(median < 20, `median ${median} ms`);
});

test("a restore's bundle lists the step the Server is handed, so the Server takes it", async () => {
  const { copyStep } = await authority;
  const { createHash } = require("node:crypto");
  const namespace = "app";
  const machine = "a".repeat(32);
  const draft = copyStep({
    cluster: "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
    namespace,
    machine,
    source: "app_vol-data",
    point: "42",
    taken_at: 1_700_000_000_000,
    into: "app_vol-data-restored",
    birth: {
      namespace,
      name: "data-restored",
      made_at: 1_700_000_100_000,
      nonce: "03".repeat(16),
      first_on: machine,
      restored: true,
    },
    operation: "0f8fad5bd9cb469fa16570867728950e",
    issued_at: 1_700_000_100_000,
    expires_at: 1_700_000_700_000,
  });
  const bundle = JSON.parse(draft.bundle);
  assert.deepEqual(bundle.steps, [{ index: 0, kind: "copy", digest: createHash("sha256").update(draft.step).digest("hex") }]);
  const step = JSON.parse(draft.step);
  assert.equal(step.point, "42");
  assert.equal(step.birth.first_on, machine);
  assert.equal(step.birth.restored, true);
});
