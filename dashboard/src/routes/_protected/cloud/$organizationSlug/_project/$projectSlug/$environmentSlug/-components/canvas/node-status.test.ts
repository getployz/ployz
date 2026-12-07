import type { DomainRow, Rollout, RowId, ServiceListing } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import type { RuntimeContainerRecord } from "#/modules/runtime/runtime.collection";
import { chipWord, containerTrouble, deployChip, issuesLabel, issuesTone, nodeLabel, nodeIssues, notSetLabel, publicDomain, runtimeLine, stagedChip, stagedSurface, statusWord, type RuntimeLens, type ServiceIssue } from "./node-status";
import { issuesText } from "./node-status-view";

const service: ServiceListing = { source: "image", change: null, applied: true, rollout: null, template: null, id: "web", row: "web:node" as RowId, name: "web", private_dns: "web" };
/** A Service no Deploy confirmed yet. */
const fresh: ServiceListing = { ...service, change: "create", applied: false };
const queued = (effect: Rollout["effect"]): Rollout => ({ stage: "queued", effect, started_at: null });
const running = (effect: Rollout["effect"]): Rollout => ({ stage: "running", effect, started_at: 100 });
const container = (state: string, health?: string): RuntimeContainerRecord =>
  ({ id: state, displayName: "web", machineId: "m", namespace: "n", kind: "service", runtime: health ? { state, health } : { state } });
const runtime = (...containers: RuntimeContainerRecord[]) => ({ containers });
const observed: RuntimeLens = { status: "observed", incomplete: false, observedAt: "2026-09-30T10:00:00Z", noServers: false, offline: new Set(), unconfirmed: new Set() };
const seen = { lens: observed, desiredReplicas: null };
/** The Runtime Watch saying something other than `observed`. */
const watch = (lens: Partial<RuntimeLens>) => ({ ...seen, lens: { ...observed, ...lens } });

describe("runtimeLine", () => {
  it("says what runs now in one word", () => {
    expect(runtimeLine(service, runtime(container("running", "healthy")), seen).word).toBe("Online");
    expect(runtimeLine(service, runtime(container("exited"), container("restarting")), seen)).toMatchObject({ word: "Crashed", tone: "crashed", down: true });
    expect(runtimeLine(service, runtime(), seen)).toMatchObject({ word: "Not running", tone: "bad", down: true });
  });

  it("says a grey Starting while its containers run but none has passed its healthcheck yet", () => {
    expect(runtimeLine(service, runtime(container("running", "starting")), seen)).toMatchObject({ word: "Starting", tone: "quiet", down: false });
    expect(runtimeLine(service, runtime(container("running", "unhealthy")), seen)).toMatchObject({ word: "Starting", tone: "quiet", down: false, checkFailing: false });
  });

  it("stays Online with its check failing while a replica that passed it once fails it now", () => {
    expect(runtimeLine(service, runtime(container("running", "failing")), seen)).toMatchObject({ word: "Online", tone: "ok", checkFailing: true });
    expect(runtimeLine(service, runtime(container("running", "healthy"), container("running", "failing")), seen))
      .toMatchObject({ word: "Online", checkFailing: true });
    expect(runtimeLine(service, runtime(container("running", "healthy")), seen).checkFailing).toBe(false);
  });

  it("distinguishes clean exits from failure exits and crash loops without hiding downtime", () => {
    const exited = (code: number) => ({ ...container("exited"), runtime: { state: "exited", code } });
    expect(runtimeLine(service, runtime(exited(0)), seen)).toMatchObject({ word: "Stopped", tone: "bad", down: true });
    expect(runtimeLine(service, runtime(exited(0), exited(1)), seen)).toMatchObject({ word: "Crashed", tone: "crashed", down: true });
    expect(runtimeLine(service, runtime(exited(0), container("restarting")), seen).word).toBe("Crashed");
    expect(runtimeLine(service, runtime(exited(0)), watch({ status: "unavailable" }))).toMatchObject({ word: "Stopped", tone: "quiet", down: false });
  });

  it("says Stopped for a run its Server stopped on request whatever its exit code, and Crashed beside any other failure exit", () => {
    const stopped = { ...container("exited"), runtime: { state: "exited", code: 1, stopped: true as const } };
    const crashed = { ...container("exited"), runtime: { state: "exited", code: 1 } };
    expect(runtimeLine(service, runtime(stopped), seen)).toMatchObject({ word: "Stopped", tone: "bad", down: true });
    expect(runtimeLine(service, runtime(stopped, crashed), seen)).toMatchObject({ word: "Crashed", tone: "crashed", down: true });
  });

  it("says Not running once the Servers' whole evidence has none of it, and Deployed while a Server is missing from it", () => {
    expect(runtimeLine(service, null, seen)).toMatchObject({ word: "Not running", down: true });
    expect(runtimeLine(service, null, watch({ incomplete: true }))).toMatchObject({ word: "Deployed", down: false });
  });

  it("says a grey Not seen running, not Crashed or Stopped, when none of its containers runs while the evidence is incomplete", () => {
    const partial = watch({ incomplete: true });
    const notSeen = { word: "Not seen running", tone: "quiet", down: false };
    expect(runtimeLine(service, runtime(container("exited"), container("restarting")), partial)).toMatchObject(notSeen);
    expect(runtimeLine(service, runtime({ ...container("exited"), runtime: { state: "exited", code: 0 } }), partial)).toMatchObject(notSeen);
    expect(nodeIssues(runtimeLine(service, runtime(container("restarting")), partial), [])).toEqual([]);
  });

  it("says Deployed, as with no record, for a record with no container while the evidence is incomplete, leftover hook or not", () => {
    const partial = watch({ incomplete: true });
    const leftoverHook = { containers: [], hookContainers: [{ ...container("exited"), kind: "hook" }] };
    expect(runtimeLine(service, runtime(), partial)).toMatchObject({ word: "Deployed", tone: "quiet", down: false });
    expect(runtimeLine(service, leftoverHook, partial)).toMatchObject({ word: "Deployed", tone: "quiet", down: false });
    expect(nodeIssues(runtimeLine(service, leftoverHook, partial), [])).toEqual([]);
    expect(runtimeLine(service, leftoverHook, seen)).toMatchObject({ word: "Not running", tone: "bad", down: true });
  });

  it("never guesses without current evidence: it waits, greys the last word with its age, or says why", () => {
    const since = new Date("2026-09-30T10:00:00Z");
    expect(runtimeLine(service, null, watch({ status: "connecting", observedAt: null })).tone).toBe("pending");
    expect(runtimeLine(service, runtime(container("exited")), watch({ status: "unavailable" }))).toEqual({ word: "Crashed", tone: "quiet", down: false, since, checkFailing: false });
    expect(runtimeLine(service, null, watch({ status: "unavailable" }))).toEqual({ word: "Not running", tone: "quiet", down: false, since, checkFailing: false });
    expect(runtimeLine(service, null, watch({ status: "unavailable", observedAt: null }))).toEqual({ word: "Status unavailable", tone: "quiet", down: false, since: null, checkFailing: false });
    expect(runtimeLine(service, null, watch({ status: "unreachable" }))).toMatchObject({ word: "Can't reach servers", tone: "unreachable" });
    expect(runtimeLine(service, null, watch({ status: "no_connection", noServers: true }))).toMatchObject({ word: "Needs a server", down: false });
  });

  it("says Not deployed for a Service never deployed, and No source for an empty one, whatever runs", () => {
    expect(runtimeLine(fresh, null, seen).word).toBe("Not deployed");
    expect(runtimeLine({ ...service, source: "empty" }, null, seen).word).toBe("No source");
    expect(runtimeLine(fresh, null, watch({ status: "unreachable" })).word).toBe("Not deployed");
    expect(nodeIssues(runtimeLine(fresh, null, seen), [])).toEqual([]);
  });

  it("says what runs for a new Service a failed Deploy still started", () => {
    expect(runtimeLine(fresh, runtime(container("restarting")), seen)).toMatchObject({ word: "Crashed", down: true });
  });

  it("never reads a first Deploy as an outage: Waiting to deploy while queued, Starting once it runs", () => {
    for (const evidence of [null, runtime()]) {
      for (const lens of [seen, watch({ status: "unreachable" })]) {
        expect(runtimeLine({ ...fresh, rollout: queued("starts") }, evidence, lens)).toMatchObject({ word: "Waiting to deploy", tone: "quiet", down: false });
      }
      expect(runtimeLine({ ...fresh, rollout: running("starts") }, evidence, seen)).toMatchObject({ word: "Starting", tone: "quiet", down: false });
    }
    // Whatever the Watch says, and before a first upload's build gives it a source.
    for (const lens of [watch({ incomplete: true }), watch({ status: "unreachable" })]) {
      expect(runtimeLine({ ...fresh, rollout: running("starts") }, null, lens)).toMatchObject({ word: "Starting", down: false });
    }
    expect(runtimeLine({ ...fresh, source: "empty", rollout: running("starts") }, null, seen).word).toBe("Starting");
    const hook: RuntimeContainerRecord = { ...container("running"), kind: "hook" };
    const preDeploy = { containers: [], hookContainers: [hook] };
    expect(runtimeLine({ ...fresh, rollout: running("starts") }, preDeploy, seen)).toMatchObject({ word: "Starting", down: false });
  });

  it("says Not running, red, for a deployed Service with no container and no Deploy in flight, leftover hook or not", () => {
    const hook: RuntimeContainerRecord = { ...container("running"), kind: "hook" };
    expect(runtimeLine(service, runtime(), seen)).toMatchObject({ word: "Not running", tone: "bad", down: true });
    const leftover = { containers: [], hookContainers: [hook] };
    expect(runtimeLine(service, leftover, seen)).toMatchObject({ word: "Not running", tone: "bad", down: true });
  });

  it("reads a deployed Service with no container by what the Deploy in flight does to it, and keeps any down record", () => {
    const exited = (code: number) => ({ ...container("exited"), runtime: { state: "exited", code } });
    const words = ([[queued("restarts"), "Waiting to deploy"], [running("restarts"), "Starting"], [running("stops"), "Stopping"], [running("deciding"), "Checking"]] as const);
    for (const [rollout, word] of words) {
      const status = runtimeLine({ ...service, rollout }, runtime(), seen);
      expect(status).toMatchObject({ word, down: false });
      expect(nodeIssues(status, [])).toEqual([]);
      expect(runtimeLine({ ...service, rollout }, runtime(exited(0)), seen)).toMatchObject({ word: "Stopped", tone: "bad", down: true });
      expect(runtimeLine({ ...service, rollout }, runtime(container("restarting")), seen)).toMatchObject({ word: "Crashed", down: true });
      expect(runtimeLine({ ...service, rollout }, runtime(container("running", "healthy")), seen)).toMatchObject({ word: "Online", tone: "ok" });
      expect(runtimeLine({ ...service, rollout }, null, { ...watch({ status: "unavailable" }) })).toMatchObject({ word: "Not running", tone: "quiet", down: false });
      expect(runtimeLine({ ...service, rollout }, null, watch({ incomplete: true }))).toMatchObject({ word: "Deployed", tone: "quiet" });
    }
  });

  it("says Degraded when fewer replicas serve than it asks for, except while a Deploy rolls them or a Server didn't report", () => {
    const one = runtime(container("running", "healthy"), container("exited"));
    expect(runtimeLine(service, one, { ...seen, desiredReplicas: 2 }).word).toBe("Degraded");
    expect(runtimeLine({ ...service, rollout: running("restarts") }, one, { ...seen, desiredReplicas: 2 }).word).toBe("Online");
    expect(runtimeLine({ ...service, rollout: queued("restarts") }, one, { ...seen, desiredReplicas: 2 }).word).toBe("Degraded");
    expect(runtimeLine(service, one, { ...seen, desiredReplicas: 1 }).word).toBe("Online");
    expect(runtimeLine(service, one, { ...watch({ incomplete: true }), desiredReplicas: 2 }).word).toBe("Online");
  });
  it("reads containers an offline Server last reported as gone: Server offline when they were all it had, Degraded when others serve", () => {
    const on = (machineId: string) => ({ ...container("running", "healthy"), id: machineId, machineId });
    const offline = watch({ offline: new Set(["m2"]) });
    expect(runtimeLine(service, runtime(on("m2")), offline)).toMatchObject({ word: "Server offline", tone: "bad", down: true });
    expect(runtimeLine(service, runtime(on("m1"), on("m2")), { ...offline, desiredReplicas: 2 })).toMatchObject({ word: "Degraded", tone: "warn" });
    expect(runtimeLine(service, runtime(on("m1"), on("m2")), { ...seen, desiredReplicas: 2 }).word).toBe("Online");
    expect(runtimeLine(service, runtime(on("m2")), { ...offline, lens: { ...offline.lens, status: "unavailable" } })).toMatchObject({ word: "Server offline", tone: "quiet", down: false });
    expect(runtimeLine(service, runtime(on("m2")), watch({ offline: new Set(["m2"]), incomplete: true }))).toMatchObject({ word: "Server offline", tone: "quiet", down: false });
  });
  it("doesn't count a copy on a Server the watch hasn't learned yet as online or offline", () => {
    const on = (machineId: string) => ({ ...container("running", "healthy"), id: machineId, machineId });
    const unknown = watch({ unconfirmed: new Set(["m2"]) });
    expect(runtimeLine(service, runtime(on("m2")), unknown)).toMatchObject({ word: "Deployed", tone: "quiet", down: false });
    expect(runtimeLine(service, runtime(on("m1"), on("m2")), { ...unknown, desiredReplicas: 2 }).word).toBe("Online");
  });
});

describe("nodeIssues", () => {
  const domain = (status: DomainRow["status"], hostname: string | null = "acme.com") => ({ status, hostname });
  const healthy = runtimeLine(service, runtime(container("running", "healthy")), seen);
  const read = (issues: readonly ServiceIssue[]) => ({ text: issuesText(issues), label: issuesLabel(issues), tone: issuesTone(issues), tabs: issues.map((issue) => `${issue.label}:${issue.tab}`) });

  it("sends a Service that's down to the tab that says why, red", () => {
    expect(read(nodeIssues(runtimeLine(service, runtime(container("exited")), seen), [])))
      .toEqual({ text: "1", label: "1 issue", tone: "bad", tabs: ["Crashed:logs"] });
    expect(read(nodeIssues(runtimeLine(service, runtime(), seen), [])))
      .toEqual({ text: "1", label: "1 issue", tone: "bad", tabs: ["Not running:deployments"] });
    expect(read(nodeIssues(runtimeLine(service, runtime(container("exited")), seen), [domain("needs_attention")])))
      .toEqual({ text: "Domain +1", label: "Domain, 2 issues", tone: "bad", tabs: ["Crashed:logs", "Domain:settings"] });
  });

  it("sends a domain needing attention to Settings, amber, and skips domains still setting up", () => {
    expect(read(nodeIssues(healthy, [domain("needs_attention"), domain("setting_up")])))
      .toEqual({ text: "Domain", label: "Domain, 1 issue", tone: "warn", tabs: ["Domain:settings"] });
    expect(nodeIssues(healthy, [domain("needs_attention", null), domain("needs_attention", null)])).toHaveLength(2);
  });

  it("counts one amber warning for a failing healthcheck, however many replicas fail it, on Settings", () => {
    const failing = runtime(container("running", "failing"), container("running", "failing"));
    expect(read(nodeIssues(runtimeLine(service, failing, seen), [])))
      .toEqual({ text: "Check failing", label: "Check failing, 1 issue", tone: "warn", tabs: ["Check failing:settings"] });
    expect(read(nodeIssues(runtimeLine(service, failing, seen), [domain("needs_attention")])).tabs).toEqual(["Check failing:settings", "Domain:settings"]);
    expect(nodeIssues(runtimeLine(service, failing, watch({ status: "unavailable" })), [])).toEqual([]);
  });

  it("counts nothing for a healthy, starting, new or empty Service, nor a grey word", () => {
    expect(nodeIssues(runtimeLine(service, runtime(container("running", "not_configured")), seen), [domain("ready")])).toEqual([]);
    expect(nodeIssues(runtimeLine(service, runtime(container("running", "starting")), seen), [])).toEqual([]);
    expect(nodeIssues(runtimeLine(service, runtime(container("exited")), watch({ status: "unavailable" })), [])).toEqual([]);
    expect(nodeIssues(runtimeLine(fresh, null, seen), [])).toEqual([]);
  });

  describe("with an open uptime incident", () => {
    it("adds one red issue named for it, on Monitoring", () => {
      expect(read(nodeIssues(healthy, [], { unreachable: "acme.com" })))
        .toEqual({ text: "Unreachable", label: "Unreachable, 1 issue", tone: "bad", tabs: ["Unreachable:monitoring"] });
      expect(read(nodeIssues(runtimeLine(service, runtime(container("running", "failing")), seen), [], { unreachable: "acme.com" })))
        .toEqual({ text: "Unreachable +1", label: "Unreachable, 2 issues", tone: "bad", tabs: ["Unreachable:monitoring", "Check failing:settings"] });
    });

    it("adds nothing when the Service is already down", () => {
      expect(read(nodeIssues(runtimeLine(service, runtime(), seen), [], { unreachable: "acme.com" })).tabs).toEqual(["Not running:deployments"]);
    });

    it("is the issue of a domain needing attention on the same hostname, red, on Settings", () => {
      expect(read(nodeIssues(healthy, [domain("needs_attention")], { unreachable: "acme.com" })))
        .toEqual({ text: "Unreachable", label: "Unreachable, 1 issue", tone: "bad", tabs: ["Unreachable:settings"] });
      expect(read(nodeIssues(healthy, [domain("needs_attention", "web.acme.ployz.app")], { unreachable: "acme.com" })).tabs)
        .toEqual(["Unreachable:monitoring", "Domain:settings"]);
    });
  });

  describe("with an OOM kill or restart in the last hour", () => {
    it("adds one amber issue named for it, on Monitoring", () => {
      expect(read(nodeIssues(healthy, [], { trouble: "OOM" })))
        .toEqual({ text: "OOM", label: "OOM, 1 issue", tone: "warn", tabs: ["OOM:monitoring"] });
    });

    it("leads beside a Service that's down, which stays red, and beside an uptime incident", () => {
      expect(read(nodeIssues(runtimeLine(service, runtime(container("exited")), seen), [], { trouble: "Restarting" })))
        .toEqual({ text: "Restarting +1", label: "Restarting, 2 issues", tone: "bad", tabs: ["Crashed:logs", "Restarting:monitoring"] });
      expect(read(nodeIssues(healthy, [], { trouble: "OOM", unreachable: "acme.com" })).text).toBe("OOM +1");
    });
  });
});
describe("containerTrouble", () => {
  const web1 = { id: "m1", name: "web-1" };
  const web2 = { id: "m2", name: "web-2" };
  const minute = 60_000;
  const now = Date.UTC(2026, 9, 12, 12);
  const oom = (replica: string, at = now - minute) => ({ kind: "oom" as const, replica, server: web1, at });
  const exit = (replica: string, ago: number, exitCode?: number, server = web1) =>
    ({ kind: "exit" as const, replica, server, at: now - ago * minute, ...(exitCode !== undefined && { exitCode }) });

  it("says Restarting for two crashes of one replica 3 minutes apart", () => {
    expect(containerTrouble([exit("c1", 4, 1), exit("c1", 1, 1)], now)).toBe("Restarting");
  });

  it("says nothing for two crashes 30 minutes apart, or for one crash", () => {
    expect(containerTrouble([exit("c1", 40, 1), exit("c1", 1, 1)], now)).toBeNull();
    expect(containerTrouble([exit("c1", 1, 1)], now)).toBeNull();
  });

  it("starts the count over after a pause longer than ten minutes", () => {
    expect(containerTrouble([exit("c1", 50, 1), exit("c1", 25, 1), exit("c1", 1, 1)], now)).toBeNull();
    expect(containerTrouble([exit("c1", 50, 1), exit("c1", 25, 1), exit("c1", 5, 1), exit("c1", 1, 1)], now)).toBe("Restarting");
  });

  it("stops saying Restarting once a loop has been quiet for ten minutes", () => {
    const loop = [exit("c1", 25, 1), exit("c1", 20, 1), exit("c1", 15, 1)];
    expect(containerTrouble(loop, now - 6 * minute)).toBe("Restarting");
    expect(containerTrouble(loop, now - 4 * minute)).toBeNull();
  });

  it("never counts an exit by a signal a stop sends, or an exit with no code or code 0", () => {
    const exits = (code?: number) => [exit("c1", 8, code), exit("c1", 6, code)];
    for (const stop of [129, 130, 131, 137, 138, 140, 143, 0]) expect(containerTrouble(exits(stop), now)).toBeNull();
    expect(containerTrouble(exits(), now)).toBeNull();
    for (const fault of [2, 132, 134, 135, 136, 139]) expect(containerTrouble(exits(fault), now)).toBe("Restarting");
  });

  it("keeps a stop between two crashes from hiding the loop and from joining it", () => {
    expect(containerTrouble([exit("c1", 5, 1), exit("c1", 3, 143), exit("c1", 1, 1)], now)).toBe("Restarting");
    expect(containerTrouble([exit("c1", 5, 1), exit("c1", 1, 143)], now)).toBeNull();
  });

  it("tells apart replicas, including the same id on different Servers", () => {
    expect(containerTrouble([exit("c1", 4, 1), exit("c2", 1, 1), exit("c3", 2, 1)], now)).toBeNull();
    expect(containerTrouble([exit("c1", 4, 1, web1), exit("c1", 1, 1, web2)], now)).toBeNull();
  });

  it("says OOM for one OOM kill, over any crash loop, and nothing for no markers", () => {
    expect(containerTrouble([oom("c1")], now)).toBe("OOM");
    expect(containerTrouble([exit("c1", 4, 1), exit("c1", 1, 1), oom("c2")], now)).toBe("OOM");
    expect(containerTrouble([], now)).toBeNull();
  });

  it("counts only markers from the hour before now", () => {
    const hour = 60 * minute;
    expect(containerTrouble([oom("c1", now - hour + 1)], now)).toBe("OOM");
    expect(containerTrouble([oom("c1", now - hour)], now)).toBeNull();
    expect(containerTrouble([exit("c1", 121, 1), exit("c1", 1, 1)], now)).toBeNull();
  });
});

describe("publicDomain", () => {
  const generated = { kind: "generated", prefix: "web", hostname: "web.acme.ployz.app", service: "web", port: null, status: "ready", reason: null, action: null } as const;
  const custom = { kind: "custom", hostname: "acme.com", service: "web", port: null, status: "setting_up", reason: null, action: null } as const;

  it("is the first custom domain, else the generated one, muted until it's set up", () => {
    expect(publicDomain([generated, custom])).toEqual({ hostname: "acme.com", live: false });
    expect(publicDomain([generated])).toEqual({ hostname: "web.acme.ployz.app", live: true });
    expect(publicDomain([{ ...custom, status: "needs_attention" }])).toEqual({ hostname: "acme.com", live: true });
    expect(publicDomain([{ ...generated, hostname: null }])).toBeNull();
  });
});

describe("deployChip", () => {
  it("puts a Deploy in flight that changes the Service first: Deploying once it runs, Queued before", () => {
    expect(deployChip({ ...service, change: "update", rollout: running("restarts") }, 2)).toEqual({ kind: "deploying", since: 100 });
    expect(deployChip({ ...service, rollout: running("deciding") }, 0)).toEqual({ kind: "deploying", since: 100 });
    expect(deployChip({ ...fresh, rollout: running("starts") }, 0)).toEqual({ kind: "deploying", since: 100 });
    expect(deployChip({ ...fresh, rollout: queued("starts") }, 0)).toEqual({ kind: "queued" });
    expect(deployChip({ ...service, change: "update", rollout: queued("restarts") }, 1)).toEqual({ kind: "queued" });
  });

  it("says what the next Deploy does otherwise", () => {
    expect(deployChip(service, 0)).toBeNull();
    expect(deployChip({ ...service, change: "create" }, 0)).toEqual({ kind: "staged", label: "New", variant: "changed" });
    expect(deployChip({ ...service, change: "update" }, 1)).toEqual({ kind: "staged", label: "1 change", variant: "changed" });
    expect(deployChip({ ...service, change: "update" }, 3)).toEqual({ kind: "staged", label: "3 changes", variant: "changed" });
    expect(deployChip({ ...service, change: "update" }, 0)).toEqual({ kind: "staged", label: "Changed", variant: "changed" });
    expect(deployChip({ ...service, change: "delete" }, 0)).toEqual({ kind: "staged", label: "Removing", variant: "destructive" });
  });
});

describe("stagedSurface", () => {
  it("is green for a new node, blue for a change and red for a removal", () => {
    expect(stagedSurface("create")).toBe("changed");
    expect(stagedSurface("update")).toBe("changed");
    expect(stagedSurface("delete")).toBe("destructive");
    expect(stagedSurface(null)).toBeUndefined();
  });
});

describe("notSetLabel", () => {
  it("counts every secret the Service has no value for", () => {
    expect(notSetLabel(["STRIPE_KEY", "WEBHOOK_SECRET"])).toBe("2 not set");
  });

  it("says nothing when every secret has a value", () => {
    expect(notSetLabel([])).toBeUndefined();
  });
});

describe("nodeLabel", () => {
  it("reads a node's name, then its card's words, skipping what it doesn't show", () => {
    const issues = nodeIssues(runtimeLine(service, runtime(container("running", "healthy")), seen), [], { unreachable: "acme.com" });
    expect(nodeLabel("api", chipWord({ kind: "queued" }), chipWord(stagedChip("update", 2)), "Can't reach servers", issuesLabel(issues), undefined))
      .toBe("api, Queued, 2 changes, Can't reach servers, Unreachable, 1 issue");
    expect(nodeLabel("redis", chipWord(null), null)).toBe("redis");
    expect(chipWord({ kind: "deploying", since: 0 })).toBe("Deploying");
  });

  it("reads the shimmer as Checking", () => {
    expect(statusWord({ word: "", tone: "pending", since: null })).toBe("Checking");
    expect(statusWord({ word: "Online", tone: "ok", since: null })).toBe("Online");
  });

  it("reads a grey word's age, as its line shows it", () => {
    const now = new Date("2026-10-29T12:00:00Z");
    expect(statusWord({ word: "Online", tone: "quiet", since: new Date("2026-10-29T09:00:00Z") }, now)).toBe("Online 3 hours ago");
  });
});
