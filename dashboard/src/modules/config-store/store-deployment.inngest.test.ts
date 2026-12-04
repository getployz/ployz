import { readFileSync } from "node:fs";
import { InngestTestEngine } from "@inngest/test";
import { Inngest } from "inngest";
import { describe, expect, it } from "vitest";
import { createRunStoreDeployment, startLimitWait, UNTIMED } from "#/modules/config-store/store-deployment.inngest";
import { GITHUB_CHECK_INTERVAL, START_WITHIN_MINUTES } from "#/modules/config-store/store-github-builds.server";
import { configDeploymentAdmitted } from "#/modules/config-store/config-store.events";
import type { ServersLacking } from "#/modules/runtime/daemon-compat.server";

const admitted = {
  name: configDeploymentAdmitted.name,
  data: { organizationId: "org", environmentId: "env", deploymentId: "dep", trigger: "github" as const },
};

async function stepsOf(remove: boolean, status: "applied" | "failed" | "unknown" = "applied") {
  const ran = { ran: { id: "dep", status, remove } };
  const order: string[] = [];
  const results = new Map<string, unknown>([
    ["begin", true],
    ["servers-lacking", { checked: true, lacking: [] }],
    ["plan-builds", []],
    ["approval-0", false],
    ["placement-0", { kind: "stopped" }],
    ["place-volumes", []],
    ["run-deployment", ran],
    ["finish-volumes", null],
    ["sweep", { deployments: [], closing: [] }],
    ["delete-orphan-mirrors", []],
  ]);
  const ids = ["record-run", ...results.keys(), "mail-failure", "sync-uptime", "forget-run", "github-starts-recorded"];
  await new InngestTestEngine({
    function: createRunStoreDeployment(new Inngest({ id: "store-deployment-order-test" })),
    events: [admitted],
    steps: ids.map((id) => ({ id, handler: () => { order.push(id); return results.get(id) ?? null; } })),
  }).execute();
  return order;
}

describe("an applied Deployment's orphan mirror scan", () => {
  it("runs after a removal's sweep, once the removed Environment no longer holds its Volumes' names", async () => {
    const order = await stepsOf(true);
    expect(order.slice(-2)).toEqual(["sweep", "delete-orphan-mirrors"]);
  });

  it("comes without a sweep for a Deployment that removes nothing", async () => {
    const order = await stepsOf(false);
    expect(order).not.toContain("sweep");
    expect(order.at(-1)).toBe("delete-orphan-mirrors");
  });
});

describe("a Deployment's failure email", () => {
  it("is sent once it ended failed or unknown, after the run is wrapped up", async () => {
    for (const status of ["failed", "unknown"] as const) {
      const order = await stepsOf(false, status);
      expect(order.slice(order.indexOf("run-deployment")))
        .toEqual(["run-deployment", "finish-volumes", "sync-uptime", "forget-run", "mail-failure"]);
    }
  });

  it("is never sent for one that applied", async () => {
    expect(await stepsOf(false)).not.toContain("mail-failure");
  });
});

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

describe("a Deployment whose Servers Cloud checks first", () => {
  const ran = async (servers: ServersLacking | string[]) => {
    const order: string[] = [];
    const results = new Map<string, unknown>([["begin", true], ["servers-lacking", servers], ["plan-builds", []], ["placement-0", { kind: "stopped" }],
      ["place-volumes", []], ["run-deployment", { ran: { id: "dep", status: "applied", remove: false } }], ["finish-volumes", null]]);
    await new InngestTestEngine({
      function: createRunStoreDeployment(new Inngest({ id: "store-deployment-servers-test" })),
      events: [admitted],
      steps: [...results.keys(), "record-run", "servers-failed", "mail-failure", "sync-uptime", "forget-run", "delete-orphan-mirrors", "github-starts-recorded"]
        .map((id) => ({ id, handler: () => { order.push(id); return results.get(id) ?? null; } })),
    }).execute();
    return order;
  };

  it("runs nothing and says so when Cloud couldn't check them", async () => {
    const order = await ran({ checked: false });
    expect(order).toContain("servers-failed");
    expect(order).toContain("mail-failure");
    expect(order).not.toContain("run-deployment");
  });

  it("runs nothing on Servers too old to run it", async () => {
    expect(await ran({ checked: true, lacking: ["web-1"] })).not.toContain("run-deployment");
  });

  it("runs once every Server can, including a run that recorded the check before it could say it couldn't", async () => {
    for (const servers of [{ checked: true, lacking: [] }, []]) {
      const order = await ran(servers);
      expect(order).toContain("run-deployment");
      expect(order).not.toContain("servers-failed");
    }
  });
});

describe("a Deploy's storage steps", () => {
  it("never sleep or wait on a run the Deploy did not start", () => {
    const deployment = read("./store-deployment.inngest.ts");
    expect(deployment).not.toContain("placement-wait");
    expect(deployment).not.toContain("step.sleep");
    expect(read("../volume-placement/volume-placement.deploy.server.ts")).not.toContain("listActiveVolumeRuns");
  });
});

describe("a Deployment with several Git Services", () => {
  const target = (service: string) => ({ build: `dep.${service}`, service, repository: "acme/web", repositoryId: 42, installationId: 7, hasNext: false });
  const builds = [target("web"), target("api"), target("docs")];
  const fresh = () => { throw new Error("a step ran its real effect"); };

  async function stepsRun(memo: ReadonlyArray<readonly [string, unknown]>) {
    const results = new Map<string, unknown>([
      ["begin", true],
      ["servers-lacking", { checked: true, lacking: [] }],
      ["plan-builds", builds],
      ["placement-0", { kind: "stopped" }],
      ["place-volumes", []],
      ["run-deployment", { ran: { id: "dep", status: "applied", remove: false } }],
      ["finish-volumes", null],
      ["delete-orphan-mirrors", []],
      ...memo,
    ]);
    const ran: string[] = [];
    await new InngestTestEngine({
      function: createRunStoreDeployment(new Inngest({ id: "store-deployment-builds-test" }), fresh),
      events: [admitted],
      steps: [...results.keys(), "record-run", "github-failed", "sync-uptime", "forget-run", "github-starts-recorded"]
        .map((id) => ({ id, handler: () => { ran.push(id); return results.get(id) ?? null; } })),
    }).execute();
    return ran;
  }

  it("starts every build in one step when the Store records each, and runs the Deployment once", async () => {
    const ran = await stepsRun([
      ["github-start-round-0", { started: [{ kind: "dispatched", runId: 9001 }, { kind: "dispatched", runId: 9002 }, { kind: "done" }], unrecorded: null, rest: [] }],
      ["github-open-web-0", false],
      ["github-open-api-0", false],
    ]);
    expect(ran.filter((id) => id.startsWith("github-"))).toEqual(["github-start-round-0", "github-starts-recorded", "github-open-web-0", "github-open-api-0"]);
    expect(ran.filter((id) => id === "run-deployment")).toHaveLength(1);
    expect(ran).not.toContain("github-failed");
  });

  it("gives a record the Store refused a step of its own, and starts the builds after it in the next round", async () => {
    const ran = await stepsRun([
      ["github-start-round-0", { started: [{ kind: "dispatched", runId: 9001 }], unrecorded: { kind: "run", build: "dep.api", run: {} }, rest: [target("docs")] }],
      ["github-record-round-0", { kind: "dispatched", runId: 9002 }],
      ["github-start-round-1", { started: [{ kind: "done" }], unrecorded: null, rest: [] }],
      ["github-open-web-0", false],
      ["github-open-api-0", false],
    ]);
    expect(ran.filter((id) => /^github-(start|record)-round/.test(id))).toEqual(["github-start-round-0", "github-record-round-0", "github-start-round-1"]);
    expect(ran.filter((id) => id.startsWith("github-open"))).toEqual(["github-open-web-0", "github-open-api-0"]);
    expect(ran.filter((id) => id === "run-deployment")).toHaveLength(1);
  });

  it("runs a run that started its builds under older step ids to the end, through the one start step", async () => {
    // What the older per-build steps recorded; the start step follows the dispatched runs and leaves the skipped build.
    const ran = await stepsRun([
      ["github-start-web", { kind: "dispatched", runId: 9001 }],
      ["github-start-api", { kind: "dispatched", runId: 9002 }],
      ["github-start-docs", { kind: "done" }],
      ["github-start-round-0", { started: [{ kind: "dispatched", runId: 9001 }, { kind: "dispatched", runId: 9002 }, { kind: "done" }], unrecorded: null, rest: [] }],
      ["github-open-web-0", false],
      ["github-open-api-0", false],
    ]);
    expect(ran.filter((id) => ["github-start-web", "github-start-api", "github-start-docs"].includes(id))).toEqual([]);
    expect(ran.filter((id) => id.startsWith("github-start-round") || id.startsWith("github-record"))).toEqual(["github-start-round-0"]);
    expect(ran.filter((id) => id === "run-deployment")).toHaveLength(1);
  });
});

describe("a GitHub build's start limit", () => {
  const opened = 1_000_000;
  const startBy = opened + START_WITHIN_MINUTES * 60_000;

  it("waits out its window, and a wake inside it proves nothing while a timeout is the start limit", () => {
    const wait = startLimitWait(opened, startBy, true);
    expect(wait.timeout).toEqual(new Date(startBy));
    expect([wait.startLimit(true), wait.startLimit(false)]).toEqual([false, true]);
  });

  it("looks at once when its window ran out before the wait began, woken or not", () => {
    const wait = startLimitWait(startBy, startBy, true);
    expect(wait.timeout).toBe("1s");
    expect([wait.startLimit(true), wait.startLimit(false)]).toEqual([true, true]);
  });

  it("polls once its look ran, or when no Builder follows GitHub", () => {
    const wait = startLimitWait(startBy + 1, startBy, false);
    expect(wait.timeout).toBe(GITHUB_CHECK_INTERVAL);
    expect([wait.startLimit(true), wait.startLimit(false)]).toEqual([false, false]);
  });

  it("keeps a walk memoized before looks returned their time on its old first look", () => {
    const wait = startLimitWait(UNTIMED, null, true);
    expect(wait.timeout).toBe(`${START_WITHIN_MINUTES}m`);
    expect([wait.startLimit(true), wait.startLimit(false)]).toEqual([true, true]);
  });
});
