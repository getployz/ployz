import type { DeploymentView, NodeOutcome, RowPhase, RowTransition, ServerRow } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { machineId } from "#/test/ids";
import { makeRunGraph } from "./run-graph";
import { makeRunTimeline } from "./run-steps";

const T0 = 1_000;
const running = (at: number, phase: RowPhase): RowTransition => ({ at: T0 + at, state: "running", phase, serving: false });
const row = (server: string, hex: string, history: RowTransition[], finished: number | null): ServerRow => ({
  machine_id: machineId(hex), server, started_at: history[1]?.at ?? null, finished_at: finished === null ? null : T0 + finished,
  history, ...(finished === null ? { state: "running", phase: "waiting_for_health", serving: false } : { state: "completed" }),
});
const service = (name: string, rows: ServerRow[]): NodeOutcome => ({ type: "service", id: `${name}-id`, name, outcome: "deployed", rows });
const deployment = (fields: Partial<DeploymentView>) => asTestDouble<DeploymentView>()({
  id: "d1", status: "applied", in_flight: false, started_at: T0, admitted_at: T0 - 5, ended_at: T0 + 60, builds: [], nodes: [],
  runtime_names: {}, preview: null, warnings: [], outcome: null,
  steps: [{ name: "planning", started_at: T0 * 1000, ended_at: (T0 + 4) * 1000 }], ...fields,
});

describe("run timeline", () => {
  it("reads each step from the rows' history from admission: the queue is a step, a row's waiting is not", () => {
    const view = deployment({
      live_at: T0 + 40,
      nodes: [service("api", [
        row("fra-1", "1", [
          { at: T0 + 4, state: "pending" }, running(20, "creating_container"), running(22, "waiting_for_health"),
          running(30, "waiting_for_switch"), running(40, "stopping_container"), { at: T0 + 45, state: "completed" },
        ], 45),
        row("fra-2", "2", [
          { at: T0 + 4, state: "pending" }, running(12, "creating_container"), running(13, "waiting_for_health"),
          running(16, "waiting_for_switch"), running(40, "stopping_container"), { at: T0 + 42, state: "completed" },
        ], 42),
      ])],
    });
    const timeline = makeRunTimeline(view, makeRunGraph(view), T0 + 100);
    expect(timeline.steps.map(({ kind, start, end }) => [kind, start, end])).toEqual([
      ["queued", 0, 5], ["plan", 5, 9], ["start", 17, 27], ["health", 18, 35], ["switch", 45, 45],
    ]);
    expect(timeline.steps.find((step) => step.kind === "health")?.items.map((item) => [item.server, item.end - item.start])).toEqual([["fra-1", 8], ["fra-2", 3]]);
    // fra-1 did the most: 2s creating, 8s checking health, 5s stopping the old copy. Its 16s Pending and 10s waiting for the switch don't count.
    expect(timeline.work.get("api-id")?.seconds).toBe(15);
    expect(timeline.elapsed).toBe(65);
  });

  it("keeps a running row's current step open up to now", () => {
    const view = deployment({
      status: "running", in_flight: true, ended_at: null,
      nodes: [service("api", [row("fra-1", "1", [{ at: T0 + 4, state: "pending" }, running(10, "waiting_for_health")], null)])],
    });
    const health = makeRunTimeline(view, makeRunGraph(view), T0 + 25).steps.find((step) => step.kind === "health");
    expect(health).toMatchObject({ start: 15, end: 30, open: true });
  });

  it("shows a Deployment no runner claimed yet as waiting up to now", () => {
    const view = deployment({ status: "queued", in_flight: true, started_at: null, ended_at: null, steps: [] });
    expect(makeRunTimeline(view, makeRunGraph(view), T0 + 25).steps).toEqual([{ kind: "queued", start: 0, end: 30, open: true, items: [] }]);
  });
});
