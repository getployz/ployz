import "@tanstack/react-start/server-only";
import type { MachineId, MetricEvent, MetricsAnswer, MetricsQuery, Moment, NamespaceOwner } from "@ployz/sdk";
import { Effect } from "effect";
import { owners } from "#/modules/config-store/store-lookup.server";
import { observeConfigured } from "#/modules/observe-store/clickhouse.server";
import { serverNames } from "#/modules/operations/operation-history.server";
import { hostHistory, serviceHistory, type CrashEvent } from "./metrics-history";
import { serverMetrics, serviceMetrics } from "./metrics-model";
import { silentSince, stepFor } from "./metrics-series";
import { FRESH_STEPS, gapNotes, serverRows, serviceRows, serviceUses } from "./metrics-summary";
import { countCrashEvents, readCrashEvents, readHostReadings, readMachineServiceRows, readServiceReadings } from "./metrics-store.server";

export type AgentMetrics =
  | { readonly type: "not_configured" }
  | { readonly type: "empty_range" }
  | { readonly type: "answered"; readonly answer: MetricsAnswer };

const EVENT_LIMIT = 50;

const silenceNote = (name: string, since: number, now: number) => `${name} hasn’t sent metrics for ${Math.max(1, Math.floor((now - since) / 60_000))} min.`;

const eventOf = (crash: CrashEvent, names: ReadonlyMap<string, string>): MetricEvent => ({
  at: Math.floor(crash.at / 1000),
  server: names.get(crash.machine) ?? crash.machine,
  namespace: crash.namespace,
  service: crash.service,
  deployment: null,
  ...(crash.reason === "out_of_memory"
    ? { kind: "oom" as const }
    : { kind: "exit" as const, ...(crash.exitCode !== null && { exit_code: crash.exitCode }), oom: false, stopped: false }),
});

/**
 * Answers the agent's `metrics` question from Cloud's ClickHouse, in Cloud's name and the Organization's rows only.
 * `readable` bounds the Namespaces of the crash events and a Server's Services it lists; a row of any other Namespace is
 * dropped, never named. The caller has already checked the permission.
 */
export const answerMetrics = Effect.fn("Metrics.answerForAgent")(function* (
  organizationId: string, query: MetricsQuery, now: number, readable: ReadonlyArray<string> | null,
) {
  const read = Math.floor(now / 1000);
  const at = (moment: Moment) => moment.kind === "at" ? moment.at : read - moment.minutes * 60;
  const since = at(query.since);
  const until = Math.min(read, query.until === undefined ? read : at(query.until));
  if (until <= since) return { type: "empty_range" } satisfies AgentMetrics;
  const window = { from: since * 1000, to: until * 1000 };
  if (!(yield* observeConfigured)) return { type: "not_configured" } satisfies AgentMetrics;
  const range = { window, stepMs: stepFor(window) };
  const reading = { ...range, at: now };
  const { subject } = query;
  // A token held to Environments hears of crashes in the Namespaces of those Environments only; `null` is every Namespace.
  const crashFilter = {
    ...(subject.kind === "service" ? { namespace: subject.namespace, service: subject.service } : { machine: subject.server.machine }),
    ...(readable !== null && { namespaces: readable }),
  };
  const [crashes, counted] = yield* Effect.all([
    readCrashEvents(organizationId, range, crashFilter),
    countCrashEvents(organizationId, range, crashFilter),
  ], { concurrency: "unbounded" });
  const notes: string[] = [];
  let metrics: MetricsAnswer["metrics"] = [];
  let services: MetricsAnswer["services"];
  let byServer: MetricsAnswer["by_server"];
  if (subject.kind === "service") {
    const { rows, latest } = yield* readServiceReadings(organizationId, range, subject.namespace, subject.service);
    const history = serviceHistory(rows, crashes, reading);
    // SAFETY: readings carry the Machine ids Cloud's Collector stamped, which are the ids `serverNames` keys by.
    const machines = query.by_server === true ? history.servers.map((entry) => entry.machine) as MachineId[] : [];
    const charts = serviceMetrics({ type: "history", window, at: now, history }, yield* serverNames(organizationId, machines));
    const silent = latest === null ? undefined : silentSince(latest, window, now);
    metrics = serviceRows(charts, window.to, silent !== undefined);
    if (query.by_server === true) {
      byServer = charts.byServer.map(({ server, series }) => ({
        server: server.name ?? server.id,
        metrics: serviceRows({ ...charts, all: series }, window.to, silent !== undefined),
      }));
    }
    if (silent !== undefined) notes.push(silenceNote(subject.service, silent, now));
    notes.push(...gapNotes(charts.allGaps));
  } else {
    const machine = subject.server.machine;
    const { rows, disk, latest } = yield* readHostReadings(organizationId, range, machine, now);
    const silent = latest === null ? undefined : silentSince(latest, window, now);
    if (rows.length === 0 && disk.length === 0 && (latest === null || silent !== undefined)) {
      notes.push(`${subject.server.name} isn’t sending metrics.`);
    } else {
      if (silent !== undefined) notes.push(silenceNote(subject.server.name, silent, now));
      const charts = serverMetrics({ type: "history", window, at: now, history: hostHistory(rows, disk, reading) });
      metrics = serverRows(charts, window.to, silent !== undefined);
      notes.push(...gapNotes(charts.gaps));
    }
    // Only the newest buckets can be a Service's reading of now, so the read starts there.
    const recent = { window: { from: Math.max(window.from, window.to - FRESH_STEPS * range.stepMs), to: window.to }, stepMs: range.stepMs };
    const [serviceRowsHere, owned] = yield* Effect.all([
      readMachineServiceRows(organizationId, recent, machine, readable),
      owners(organizationId),
    ], { concurrency: "unbounded" });
    const named = new Map(owned.map((row): [string, NamespaceOwner] => [row.namespace, { project: row.project, environment: row.environment }]));
    services = serviceUses(serviceRowsHere, recent.window, range.stepMs, silent !== undefined, named);
  }
  if (metrics.length === 0 && notes.length === 0) notes.push("No readings in this range.");
  if (query.deployment !== null) notes.push("Metrics and crash events aren’t split by Deployment, so these cover every Deployment.");
  notes.push("Restarts aren’t recorded.");
  const total = counted.oomKills + counted.exits;
  const listed = Math.min(crashes.length, EVENT_LIMIT);
  if (total > listed) notes.push(`The events are the newest ${listed} of ${total} crashes; the counts cover all ${total}.`);
  // SAFETY: crash events carry the Machine ids Cloud's Collector stamped, which are the ids `serverNames` keys by.
  const machines = [...new Set(crashes.map((crash) => crash.machine))] as MachineId[];
  const names = yield* serverNames(organizationId, machines);
  const newest = [...crashes].sort((left, right) => right.at - left.at);
  const answer: MetricsAnswer = {
    since, until, metrics,
    oom_kills: counted.oomKills,
    exits: counted.exits,
    events: newest.slice(0, listed).map((crash) => eventOf(crash, names)),
    notes,
    seen: { seen_by: null, observed_at: read, read_at: read, age_seconds: 0, from: "cloud_cache", unanswered: [] },
    ...(services !== undefined && { services }),
    ...(byServer !== undefined && { by_server: byServer }),
  };
  // `ployz` up to 0.4.0-beta.3 refuses a metrics answer without `restarts`, so it still gets the field. Cloud records no
  // restarts; newer CLIs ignore it and the answer type no longer has it.
  // TODO(0.4 GA): drop `released` once 0.4.0 ships; the CLIs that need it are then pre-release.
  const released = { restarts: 0 };
  return { type: "answered", answer: { ...answer, ...released } } satisfies AgentMetrics;
});
