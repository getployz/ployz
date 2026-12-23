import { expect, it } from "vitest";
import type { RuntimeContainerRow } from "#/modules/runtime/runtime.collection";
import { copiesState } from "./environment-model";
import { leftToSay, serviceRuns } from "./service-runs";

const copy = (name: string, machineId: string, runtime: NonNullable<RuntimeContainerRow["runtime"]>, published: string[] = []): RuntimeContainerRow => ({
  id: `${name}-${machineId}`, displayName: name, machineId, namespace: "shop--production", kind: "service_container",
  identity: `shop--production/${name}`, serviceId: name, createdAt: 1, published, runtime,
});
const server = (name: string, over: { unanswered?: boolean; capabilities?: string[] } = {}) =>
  ({ id: name, name, membership: "up", unanswered: false, capabilities: ["ployz.container.ensure.v1"], ...over });

const RUNNING = { state: "running", health: "healthy" };
const STOPPED = { state: "exited", code: 143, stopped: true as const };
const runOf = (...input: Parameters<typeof serviceRuns>) => serviceRuns(...input)[0] ?? expect.fail("no Service");
const words = (copies: Parameters<typeof copiesState>[0]["copies"]) => copiesState({ isNew: false, copies }).words;

it("reads a Service stopped on purpose as stopped, and one that crashed as not running", () => {
  const servers = [server("web-1"), server("web-2")];
  const state = (...runtimes: NonNullable<RuntimeContainerRow["runtime"]>[]) =>
    words(runOf(runtimes.map((runtime, index) => copy("web", `web-${index + 1}`, runtime)), servers, "shop--production").copies);
  expect(state(STOPPED, STOPPED)).toBe("Stopped");
  expect(state(STOPPED, { state: "exited", code: 1 })).toBe("Not running");
  expect(state(STOPPED, RUNNING)).toBe("1 of 2 running");
});

it("never reads a copy that gets no requests as serving", () => {
  const runs = (...runtimes: NonNullable<RuntimeContainerRow["runtime"]>[]) =>
    runOf(runtimes.map((runtime, index) => copy("web", `web-${index + 1}`, runtime)), [server("web-1"), server("web-2")], "shop--production");
  const unrouted = { ...RUNNING, unrouted: true as const };
  expect(runs(unrouted)).toMatchObject({ serving: 0 });
  expect(words(runs(unrouted).copies)).toBe("Running, gets no requests");
  expect(words(runs(unrouted, RUNNING).copies)).toBe("1 of 2 get requests");
});

it("names an offline Server and never counts what it last reported", () => {
  const run = runOf([copy("web", "web-1", STOPPED, ["www.example.test"]), copy("web", "web-2", RUNNING)], [server("web-1"), server("web-2", { unanswered: true })], "shop--production");
  expect(run).toMatchObject({ hosts: ["www.example.test"], serving: 0, offline: ["web-2"], serversOff: ["web-2"] });
  expect(words(run.copies)).toBe("Stopped");
  expect(leftToSay(run, "stop", { finished: true, done: ["web-1"], failed: [], untouched: [], unanswered: ["web-2", "web-9"] }))
    .toEqual(["web-2 didn't answer, so its copy wasn't stopped."]);
});

it("names the Servers with a copy whose Ployz can't be asked", () => {
  const servers = [server("web-1", { capabilities: ["ployz.logs.tail.v1"] }), server("web-2"), server("web-3", { capabilities: ["ployz.logs.tail.v1"] })];
  expect(runOf([copy("web", "web-1", RUNNING), copy("web", "web-2", RUNNING)], servers, "shop--production").outdated).toEqual(["web-1"]);
});

it("says a slow stop is still going until its copies are down", () => {
  const during = (runtime: NonNullable<RuntimeContainerRow["runtime"]>) =>
    leftToSay(runOf([copy("web", "web-1", runtime)], [server("web-1")], "shop--production"), "stop", { finished: false });
  expect(during(RUNNING)).toEqual(["Still stopping. It finishes even if you close this tab."]);
  expect(during(STOPPED)).toEqual([]);
});
