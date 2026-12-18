"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const fleetConnections = require("./fleet-connections");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ployz-sdk-prepare-"));
fs.copyFileSync(path.join(process.env.PLOYZ_SDK_PACKAGE, "index.js"), path.join(dir, "index.js"));
fs.copyFileSync(path.join(process.env.PLOYZ_SDK_PACKAGE, "runtime-logs.js"), path.join(dir, "runtime-logs.js"));
fs.copyFileSync(path.join(process.env.PLOYZ_SDK_PACKAGE, "wrap.js"), path.join(dir, "wrap.js"));
require("./place-addon.js")(process.env.PLOYZ_SDK_ADDON, dir);
const sdk = require(dir);

(async () => {
  const client = await sdk.connect({ connections: fleetConnections(process.env.PLOYZ_SOCKET_DIRECTORY, process.env.PLOYZ_MACHINE_ID) });
  try {
    const checkout = path.join(dir, "checkout");
    fs.mkdirSync(path.join(checkout, "apps/api"), { recursive: true });
    fs.writeFileSync(path.join(checkout, "Dockerfile"), "FROM scratch\n");
    const input = {
      deployment: {
        namespace: "app",
        snapshots: [{
          config: {
            version: 2, privateDns: "api",
            source: { version: 2, type: "git", repository: "acme/api", repositoryId: 42,
              access: { type: "github-installation", installationId: 7 }, rootDir: "/apps/api", branch: { type: "connected", name: "main" } },
            build: { buildMethod: "dockerfile", dockerfilePath: "../../Dockerfile", command: null },
            preDeployCommand: null, startCommand: null,
            healthcheck: { type: "none" }, restartPolicy: "unless-stopped",
          },
          resolvedEnv: { PUBLIC_BUILD_VALUE: "frozen" },
        }],
        volumes: [],
      },
      sources: { api: checkout },
      source_commits: { api: "a".repeat(40) },
    };
    const cancelled = new AbortController();
    cancelled.abort();
    assert.throws(() => client.prepare(input, { signal: cancelled.signal }),
      error => error.name === "AbortError");
    const preparation = client.prepare(input);
    if (process.env.PLOYZ_PREPARATION_OUTCOME === "success") {
      const prepared = await preparation.finished;
      const events = [];
      for await (const event of preparation) events.push(event);
      assert.ok(events.some(event => event.Delivered), "image delivery finishes before confirmation");
      assert.ok(prepared.operations.length > 0);
      assert.match(prepared.buildReceipts.api.fingerprint, /^[0-9a-f]{64}$/);
      assert.match(prepared.buildReceipts.api.image.reference, /^sha256:/);
      const running = prepared.confirm();
      assert.throws(() => prepared.confirm(), "confirmation is single-use");
      const outcome = await running.finished;
      assert.equal(outcome.type, "success", JSON.stringify(outcome));
    } else if (process.env.PLOYZ_PREPARATION_OUTCOME === "cancel") {
      let cancelled = false;
      for await (const event of preparation) {
        if (event.Build?.Stage === "Building") {
          preparation.abort();
          cancelled = true;
        }
      }
      assert.ok(cancelled, "quiet execution must remain cancellable");
      await assert.rejects(preparation.finished, error => {
        assert.ok(error instanceof sdk.RpcError);
        assert.equal(error.details.preparation.kind, "cancelled");
        assert.equal(error.details.preparation.stage, "Building");
        assert.deepEqual(error.details.preparation.work, { api: "Unattempted" });
        assert.match(error.message, /cleanup complete/);
        return true;
      });
    } else if (process.env.PLOYZ_PREPARATION_OUTCOME === "cancel-transfer") {
      while (!fs.existsSync(process.env.PLOYZ_TRANSFER_STARTED)) {
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      preparation.abort();
      await assert.rejects(preparation.finished, error => {
        assert.ok(error instanceof sdk.RpcError);
        assert.equal(error.details.preparation.kind, "cancelled");
        return true;
      });
    } else if (process.env.PLOYZ_PREPARATION_OUTCOME === "selection") {
      await assert.rejects(preparation.finished, error => {
        assert.equal(error.details.preparation.kind, "failed");
        assert.equal(error.details.preparation.stage, "Selection");
        assert.equal(error.details.preparation.rejections["builds disabled"], 1);
        assert.match(error.message, /no build was started/);
        return true;
      });
    } else {
      // Terminal completion must not depend on draining the progress iterator.
      await assert.rejects(preparation.finished, error => {
        assert.ok(error instanceof sdk.RpcError);
        assert.equal(error.details.preparation.kind, process.env.PLOYZ_PREPARATION_OUTCOME);
        assert.equal(error.details.preparation.stage, "Admission");
        assert.deepEqual(error.details.preparation.work, { api: "Unattempted" });
        return true;
      });
      const events = [];
      for await (const event of preparation) events.push(event);
      assert.ok(events.length > 0, "buffered progress remains readable after rejection");
    }
    assert.ok(await client.about(), "failed preparation must not close the client");
  } finally {
    client.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
