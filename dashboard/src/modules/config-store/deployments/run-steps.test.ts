import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { machineId } from "#/test/ids";
import { makeRunGraph } from "./run-graph";
import { makeRunTimeline } from "./run-steps";
import { type DeploymentStep, type DeploymentView, type NodeOutcome, type RowPhase, type RowTransition, type ServerRow } from "#/modules/config-store/store-view-types";

const T0 = 1_000;
const running = (at: number, phase: RowPhase): RowTransition => ({ at: T0 + at, state: "running", phase, serving: false });
const row = (server: string, hex: string, history: RowTransition[], finished: number | null): ServerRow => ({
  machine_id: machineId(hex), server, started_at: history[1]?.at ?? null, finished_at: finished === null ? null : T0 + finished,
  history, ...(finished === null ? { state: "running", phase: "waiting_for_health", serving: false } : { state: "completed" }),
});
const service = (name: string, rows: ServerRow[]): NodeOutcome => ({ type: "service", id: `${name}-id`, name, outcome: "deployed", rows });
const step = (name: DeploymentStep["name"], from: number, to: number | null, service?: string): DeploymentStep => {
  const recorded: DeploymentStep = { name, started_at: (T0 + from) * 1000 };
  if (to !== null) recorded.ended_at = (T0 + to) * 1000;
  if (service) recorded.service = service;
  return recorded;
};
const deployment = (fields: Partial<DeploymentView>) => asTestDouble<DeploymentView>()({
  id: "d1", status: "applied", in_flight: false, started_at: T0, admitted_at: T0 - 5, ended_at: T0 + 60, builds: [], nodes: [],
  runtime_names: {}, preview: null, warnings: [], outcome: null, steps: [], ...fields,
});

describe("run timeline", () => {
  it("draws the recorded steps as they are, from admission, each spanning its Services", () => {
    const view = deployment({
      steps: [
        step("queued", -5, 0), step("planning", 0, 4), step("starting", 6, 20, "api"), step("starting", 8, 30, "web"),
        step("waiting_for_new_routes", 30, 40, "web"), step("stopping_old", 41, 45, "web"), step("recording", 45, 60),
      ],
      nodes: [service("api", [row("fra-1", "1", [{ at: T0 + 4, state: "pending" }, running(6, "creating_container"), { at: T0 + 20, state: "completed" }], 20)])],
    });
    const timeline = makeRunTimeline(view, makeRunGraph(view), T0 + 100);
    expect(timeline.steps.map(({ name, start, end }) => [name, start, end])).toEqual([
      ["queued", 0, 5], ["planning", 5, 9], ["starting", 11, 35], ["waiting_for_new_routes", 35, 45], ["stopping_old", 46, 50], ["recording", 50, 65],
    ]);
    expect(timeline.steps.find((item) => item.name === "starting")?.items.map((item) => [item.name, item.end - item.start])).toEqual([["web", 22], ["api", 14]]);
    expect(timeline.work.get("api-id")?.seconds).toBe(14);
    expect(timeline.elapsed).toBe(65);
  });

  it("charts a row queued on its Server as waiting, not as work", () => {
    const queued: RowTransition = { at: T0 + 6, state: "running", phase: "starting", serving: false, wait: { step: "queued" } };
    const view = deployment({
      nodes: [service("api", [row("fra-1", "1", [{ at: T0 + 4, state: "pending" }, queued, running(10, "creating_container"), { at: T0 + 20, state: "completed" }], 20)])],
    });
    expect(makeRunTimeline(view, makeRunGraph(view), T0 + 100).work.get("api-id")?.seconds).toBe(10);
  });

  it("keeps a step that hasn't ended open up to now while the Deployment runs", () => {
    const view = deployment({ status: "running", in_flight: true, ended_at: null, steps: [step("queued", -5, 0), step("starting", 10, null, "api")] });
    const starting = makeRunTimeline(view, makeRunGraph(view), T0 + 25).steps.find((item) => item.name === "starting");
    expect(starting).toMatchObject({ start: 15, end: 30, open: true });
  });

  it("marks a step that never ended in a Deployment that did as where it stopped, and widens the axis to late cleanup", () => {
    const view = deployment({ status: "failed", steps: [step("waiting_for_new_routes", 10, null, "api"), step("stopping_old", 50, 80, "web")] });
    const timeline = makeRunTimeline(view, makeRunGraph(view), T0 + 200);
    expect(timeline.steps.find((item) => item.name === "waiting_for_new_routes")).toMatchObject({ open: false, stopped: true });
    expect(timeline.span).toBe(85);
  });

  it("keeps retiring old copies running while an applied Deployment's cleanup goes on", () => {
    const view = deployment({ cleanup: "pending", steps: [step("planning", 0, 4), step("stopping_old", 50, null, "web")] });
    const timeline = makeRunTimeline(view, makeRunGraph(view), T0 + 90);
    expect(timeline.steps.find((item) => item.name === "stopping_old")).toMatchObject({ start: 55, end: 95, open: true, stopped: false });
    expect(timeline.span).toBe(95);
  });

  it("shows a Deployment no runner claimed yet as waiting up to now", () => {
    const view = deployment({ status: "queued", in_flight: true, started_at: null, ended_at: null });
    expect(makeRunTimeline(view, makeRunGraph(view), T0 + 25).steps).toEqual([{ name: "queued", start: 0, end: 30, open: true, stopped: false, items: [] }]);
  });
});
