import type { DeploymentView, RowTransition, ServerRow } from "@ployz/sdk";
import { rowTiming, type RunGraph, type RunNode } from "./run-graph";
import { formatRunSpan } from "./run-waterfall";

/** What a row was doing between two of its recorded states. */
export type SpanKind = "waiting" | "create" | "start" | "health" | "hook" | "switch" | "stop" | "remove" | "rollback";

export const spanNames = {
  waiting: "Waiting", create: "Create", start: "Start", health: "Health check", hook: "Hook", switch: "Wait for switch",
  stop: "Stop old", remove: "Remove", rollback: "Roll back",
} satisfies Record<SpanKind, string>;

/** Seconds from the run's start. `open` while it still runs. */
export type Span = { kind: SpanKind; start: number; end: number; open: boolean };

/** Waiting spans are time the row spent on something else: its turn, its dependencies, the switch. */
export const waits = (span: Span) => span.kind === "waiting" || span.kind === "switch";

function kindOf(transition: RowTransition): SpanKind | null {
  if (transition.state === "pending") return "waiting";
  if (transition.state !== "running") return null;
  switch (transition.phase) {
    case "starting": return "start";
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

/** A step of the whole deploy: one row, however many Services and Servers it ran on. */
export type StepKind = "build" | "plan" | "prepare" | "start" | "health" | "switch" | "remove";
export const stepNames = {
  build: "Build", plan: "Plan", prepare: "Pull and prepare", start: "Start copies", health: "Health checks", switch: "Switch traffic",
  remove: "Remove old",
} satisfies Record<StepKind, string>;

/** One Service's part in a step on one Server, or one build. */
export type StepItem = { name: string; server?: string; start: number; end: number; open: boolean };
export type Step = { kind: StepKind; start: number; end: number; open: boolean; items: StepItem[] };

/** A node's own work on its busiest Server, or a build's whole run: what it spent doing, not waiting. */
export type NodeWork = { spans: { start: number; end: number; open: boolean }[]; seconds: number };

export type RunTimeline = {
  /** Axis length in seconds, at least 10. */
  span: number; elapsed: number; live: boolean; steps: Step[];
  /** Each node's spans on each Server, by node id. */
  rows: Map<string, { server: string; machine: string; spans: Span[] }[]>;
  work: Map<string, NodeWork>;
};

const stepOf = {
  waiting: null, create: "start", start: "start", health: "health", hook: "health", switch: null, stop: "remove", remove: "remove", rollback: null,
} satisfies Record<SpanKind, StepKind | null>;

const rowsOf = (node: RunNode): ServerRow[] => node.type === "build" ? [] : node.type === "untargeted" ? node.rows : node.node.rows;

/**
 * The Deployment as the steps of one deploy on one time axis from its claim: its builds, planning, pulling images and
 * preparing (from planning's end to the first row starting work, all of which the Store records only as Pending), then
 * starting copies, health checks, the one traffic switch and removing old copies, each from its first start to its last
 * end on any Server. `now` (Unix seconds) closes what still runs.
 */
export function makeRunTimeline(deployment: DeploymentView, graph: RunGraph, now: number): RunTimeline {
  const live = deployment.in_flight;
  const t0 = deployment.started_at ?? deployment.admitted_at;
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

  const items = new Map<StepKind, StepItem[]>();
  const add = (kind: StepKind, item: StepItem) => items.set(kind, [...(items.get(kind) ?? []), item]);
  for (const node of graph.nodes) {
    if (node.type === "build") {
      const span = work.get(node.id)?.spans[0];
      if (span) add("build", { name: node.name, ...span });
      continue;
    }
    if (node.type !== "service" && node.type !== "untargeted") continue;
    for (const row of rows.get(node.id) ?? []) {
      // A row's create, start and health join into one item per step.
      const merged = new Map<StepKind, StepItem>();
      for (const span of row.spans) {
        const kind = stepOf[span.kind];
        if (!kind) continue;
        const item = merged.get(kind);
        merged.set(kind, item ? { ...item, end: span.end, open: span.open } : { name: node.name, server: row.server, start: span.start, end: span.end, open: span.open });
      }
      for (const [kind, item] of merged) add(kind, item);
    }
  }
  const took = (item: StepItem) => item.end - item.start;
  const stepFrom = (kind: StepKind, list: StepItem[]): Step => ({
    kind, items: [...list].sort((a, b) => took(b) - took(a)), open: list.some((item) => item.open),
    start: Math.min(...list.map((item) => item.start)), end: Math.max(...list.map((item) => item.end)),
  });

  const steps: Step[] = [];
  const builds = items.get("build");
  if (builds?.length) steps.push(stepFrom("build", builds));
  const planning = deployment.steps.find((step) => step.name === "planning" && !step.service);
  const planEnd = planning ? (planning.ended_at ?? (live ? end * 1000 : null)) : null;
  if (planning && planEnd !== null) {
    steps.push({ kind: "plan", start: planning.started_at / 1000 - t0, end: planEnd / 1000 - t0, open: planning.ended_at === undefined && live, items: [] });
  }
  const working = [...rows.values()].flat().flatMap(({ spans }) => spans.filter((span) => !waits(span)));
  if (planning?.ended_at !== undefined) {
    const from = planning.ended_at / 1000 - t0;
    const firstWork = working.length ? Math.min(...working.map((span) => span.start)) : null;
    const until = firstWork ?? (live ? elapsed : null);
    if (until !== null && until - from >= 1) steps.push({ kind: "prepare", start: from, end: until, open: firstWork === null && live, items: [] });
  }
  for (const kind of ["start", "health"] as const) {
    const list = items.get(kind);
    if (list?.length) steps.push(stepFrom(kind, list));
  }
  if (deployment.live_at !== undefined) {
    const at = deployment.live_at - t0;
    steps.push({ kind: "switch", start: at, end: at, open: false, items: [] });
  }
  const removes = items.get("remove");
  if (removes?.length) steps.push(stepFrom("remove", removes));
  return { span: Math.max(elapsed, 10), elapsed, live, steps, rows, work };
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
