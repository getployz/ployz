import type { StepName as AnyStepName } from "@ployz/sdk";
import { rowTiming, type RunGraph, type RunNode } from "./run-graph";
import { formatRunSpan } from "./run-waterfall";
import { type DeploymentView, type RowTransition, type ServerRow } from "#/modules/config-store/store-view-types";

/** What a row was doing between two of its recorded states. */
export type SpanKind = "waiting" | "pull" | "create" | "start" | "health" | "hook" | "switch" | "stop" | "remove" | "rollback";

export const spanNames = {
  waiting: "Waiting", pull: "Pull", create: "Create", start: "Start", health: "Health check", hook: "Hook", switch: "Wait for switch",
  stop: "Stop old", remove: "Remove", rollback: "Roll back",
} satisfies Record<SpanKind, string>;

/** Seconds from the run's start. `open` while it still runs. */
export type Span = { kind: SpanKind; start: number; end: number; open: boolean };

/** Waiting spans are time the row spent on something else: its turn, its dependencies, the switch. */
export const waits = (span: Span) => span.kind === "waiting" || span.kind === "switch";

function kindOf(transition: RowTransition): SpanKind | null {
  if (transition.state === "pending") return "waiting";
  if (transition.state !== "running") return null;
  if (transition.wait?.step === "queued") return "waiting";
  switch (transition.phase) {
    case "starting": return "start";
    case "pulling_image": return "pull";
    case "creating_container": return "create";
    case "starting_container":
    case "updating_container": return "start";
    case "waiting_for_health": return "health";
    case "waiting_for_hook": return "hook";
    case "waiting_for_switch": return "switch";
    case "stopping_container": return "stop";
    case "removing_container":
    case "removing_volume": return "remove";
    case "compensating": return "rollback";
    case "unrecognized": return null;
    default: return transition.phase satisfies never;
  }
}

/**
 * Every state a row passed through, as spans from `t0`, read from the history the Store keeps for it. A row recorded
 * before history was kept reads as one span from its start to its end.
 */
export function rowSpans(row: ServerRow, t0: number, now: number, live: boolean): Span[] {
  const history = row.history ?? [];
  const end = row.finished_at ?? now;
  const open = live && row.finished_at === null;
  if (!history.length) {
    const timing = rowTiming([row]);
    return timing ? [{ kind: "start", start: timing.started - t0, end: (timing.finished ?? now) - t0, open }] : [];
  }
  return history.flatMap((transition, index): Span[] => {
    const kind = kindOf(transition);
    const next = history[index + 1];
    const stop = next ? next.at : end;
    if (!kind || (stop <= transition.at && next)) return [];
    return [{ kind, start: transition.at - t0, end: Math.max(stop, transition.at) - t0, open: !next && open }];
  });
}

/** A step this build knows how to draw; one a newer runner added is left out. */
export type StepName = Exclude<AnyStepName, "unrecognized">;

/** How each step of a Deploy reads, and whether it is time spent waiting rather than working. */
export const stepNames = {
  queued: ["Queued", true], receiving: ["Receive", false], fetching_source: ["Fetch source", false],
  preparing: ["Prepare", false], uploading: ["Upload", false], starting_builder: ["Start builder", false], building: ["Build", false],
  planning: ["Plan", false], delivering_image: ["Deliver image", false], pulling_images: ["Pull images", false],
  starting: ["Start copies", false], health_check: ["Health checks", true], waiting_for_new_routes: ["Wait for new routes", true],
  waiting_for_switch: ["Wait for the switch", true], switching_traffic: ["Switch traffic", false],
  waiting_for_old_routes: ["Wait for old routes", true], stopping_old: ["Stop old copies", false],
  checking_ingress: ["Check ingress", false], recording: ["Save results", true], catching_up: ["Catch up", false],
  moving: ["Move", false],
} satisfies Record<StepName, readonly [string, boolean]>;

/** Whether this build knows how to draw `name`: a newer runner's step reads as unrecognized, or as a name older code never saw. */
const known = (name: string): name is StepName => Object.hasOwn(stepNames, name);

/** One Service's part in a step. `stopped` when it never ended and nothing runs it any more. */
export type StepItem = { name: string; start: number; end: number; open: boolean; stopped: boolean };
/** A step of the whole deploy as its runner recorded it: one row, however many Services it ran for. `stopped` when it
 * never ended and nothing runs it any more: where the deploy stopped. */
export type Step = { name: StepName; start: number; end: number; open: boolean; stopped: boolean; items: StepItem[] };

/** A node's own work on its busiest Server, or a build's whole run: what it spent doing, not waiting. */
export type NodeWork = { spans: { start: number; end: number; open: boolean }[]; seconds: number };

export type RunTimeline = {
  /** Axis length in seconds, at least 10. */
  span: number; elapsed: number; live: boolean; steps: Step[];
  /** Each node's spans on each Server, by node id. */
  rows: Map<string, { server: string; machine: string; spans: Span[] }[]>;
  work: Map<string, NodeWork>;
};

const rowsOf = (node: RunNode): ServerRow[] => node.type === "build" ? [] : node.type === "untargeted" ? node.rows : node.node.rows;

/**
 * The Deployment on one time axis from its admission: its steps as their runner and Cloud recorded them, each from its
 * first start to its last end for any Service, in the order they started. One no runner has claimed yet waits up to
 * now. `now` (Unix seconds) closes what still runs.
 */
export function makeRunTimeline(deployment: DeploymentView, graph: RunGraph, now: number): RunTimeline {
  const live = deployment.in_flight;
  const t0 = deployment.admitted_at;
  const end = live ? now : deployment.ended_at ?? now;
  const elapsed = Math.max(end - t0, 0);
  const rows = new Map(graph.nodes.map((node) => [node.id, rowsOf(node).map((row) => ({
    server: row.server, machine: row.machine_id, spans: rowSpans(row, t0, end, live),
  }))]));

  const work = new Map<string, NodeWork>();
  for (const node of graph.nodes) {
    if (node.type === "build") {
      const timing = node.timing;
      if (timing) {
        const span = { start: timing.started - t0, end: (timing.finished ?? end) - t0, open: timing.finished === null && live };
        work.set(node.id, { spans: [span], seconds: span.end - span.start });
      }
      continue;
    }
    const busiest = (rows.get(node.id) ?? [])
      .map(({ spans }) => spans.filter((span) => !waits(span)))
      .map((spans) => ({ spans, seconds: spans.reduce((sum, span) => sum + span.end - span.start, 0) }))
      .reduce<NodeWork | undefined>((best, item) => (!best || item.seconds > best.seconds ? item : best), undefined);
    if (busiest) work.set(node.id, busiest);
  }

  const at = (ms: number) => ms / 1000 - t0;
  // Old copies can still be stopping after the Deployment ended: that step runs on while its cleanup does.
  const tidying = deployment.cleanup === "pending";
  const byName = new Map<StepName, StepItem[]>();
  for (const step of deployment.steps) {
    if (!known(step.name)) continue;
    const unended = step.ended_at === undefined;
    const running = live || (tidying && step.name === "stopping_old");
    const item = {
      name: step.service ?? "", start: at(step.started_at), end: unended ? (running ? now - t0 : at(step.started_at)) : at(step.ended_at ?? 0),
      open: unended && running, stopped: unended && !running,
    };
    byName.set(step.name, [...(byName.get(step.name) ?? []), item]);
  }
  const last = Math.max(end - t0, ...[...byName.values()].flat().map((item) => item.end));
  const took = (item: StepItem) => item.end - item.start;
  const steps: Step[] = [...byName].map(([name, items]) => ({
    name, items: items.filter((item) => item.name).sort((a, b) => took(b) - took(a)), open: items.some((item) => item.open),
    stopped: items.some((item) => item.stopped), start: Math.min(...items.map((item) => item.start)), end: Math.max(...items.map((item) => item.end)),
  }));
  if (deployment.started_at == null && live && !byName.has("queued")) {
    steps.push({ name: "queued", start: 0, end: end - t0, open: true, stopped: false, items: [] });
  }
  steps.sort((a, b) => a.start - b.start);
  return { span: Math.max(last, 10), elapsed, live, steps, rows, work };
}

/** Round ticks inside the axis, three to five of them. */
export function runTicks(span: number): number[] {
  const step = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600].find((candidate) => span / candidate <= 5) ?? 7200;
  const ticks: number[] = [];
  for (let tick = step; tick < span - step * 0.3; tick += step) ticks.push(tick);
  return ticks;
}

/** A step or span's length: "<1s" rather than "0s" for one that took under a second. */
export const formatTook = (seconds: number) => (seconds < 1 ? "<1s" : formatRunSpan(seconds));
