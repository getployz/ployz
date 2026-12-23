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
const ruleSource = (service) => ({
  service,
  repository: "Ployz-test/lab-service",
  repository_id: 1450985696,
  branch: "main",
  root_dir: ".",
  build: { buildMethod: "dockerfile", dockerfilePath: "Dockerfile" },
});
const ruleView = {
  environment: { id: "33333333-3333-3333-3333-333333333333", project: "shop", name: "production", revision: 1 },
  namespace: "app",
  sources: [ruleSource("web")],
  target: [ruleSpec("web", "one"), ruleSpec("cache", "two")],
  changed: [],
};
// A Save's tap: no version, only the Source step drafted from `view`.
const saving = (view) => ({
  cluster: "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
  namespace: view.namespace,
  services: [],
  operation: "44".repeat(16),
  issued_at: 1000,
  expires_at: 601000,
  seed: Array.from({ length: 16 }, () => 3),
  against: { trusted: {}, containers: [] },
  source: { rules: [], sources: view.sources, target: view.target, machines: ["2".repeat(32), "1".repeat(32)], owner_id: 278111222 },
});

test("a rule covers each Service that builds from GitHub, naming no particular passkey", async () => {
  const { versionSteps } = await authority;
  const { body, summary } = versionSteps(saving(ruleView)).source;
  assert.equal(JSON.parse(body).signer, "passkey");
  assert.deepEqual(summary.services.map((service) => service.name), ["web"]);
});

test("turning a rule off signs its next generation, and refuses with no rule on", async () => {
  const { autoDeployRuleEndBody, versionSteps } = await authority;
  const body = versionSteps(saving(ruleView)).source.body;
  const kept = { ...ruleView, rules: [{ body, signatures: [] }] };
  const rule = JSON.parse(body).rule;
  const off = JSON.parse(autoDeployRuleEndBody(kept, { rule, issued_at: 2000, signer: "passkey" }).body);
  assert.deepEqual([off.generation, off.ended, off.issued_at], [2, true, 2000]);
  assert.throws(() => autoDeployRuleEndBody(ruleView, { rule, issued_at: 2000, signer: "passkey" }), /no automatic deploy rule/);
});

test("a rule over 20 Services drafts in under 20 ms", async () => {
  const { versionSteps } = await authority;
  const names = Array.from({ length: 20 }, (_, index) => `web${index}`);
  const view = { ...ruleView, sources: names.map(ruleSource), target: names.map((name) => ruleSpec(name, name)) };
  versionSteps(saving(view));
  const times = Array.from({ length: 21 }, () => {
    const started = process.hrtime.bigint();
    versionSteps(saving(view));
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

// The approval page signs these with the person's passkey, so a reading key must ask for reading and nothing else.
test("a reading key only reads, and the passkey answers its bundle alone", async () => {
  const { browserKey, bundleChallenge, passkeyReaderStep } = await authority;
  const { createHash } = require("node:crypto");
  const draft = passkeyReaderStep({
    cluster: "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
    key: browserKey(new Uint8Array(32).fill(7)),
    key_expires_at: 1_700_000_000_000,
    members: [],
    operation: "0f8fad5bd9cb469fa16570867728950e",
    issued_at: 1000,
    expires_at: 601_000,
  });
  assert.deepEqual(JSON.parse(draft.step).change.key.access, { kind: "visitor" });
  assert.deepEqual(
    Buffer.from(bundleChallenge(draft.bundle)),
    createHash("sha256").update(`ployz-authority/v1\nworkflow\n${draft.bundle}`).digest(),
  );
  assert.throws(() => bundleChallenge(draft.step));
});
