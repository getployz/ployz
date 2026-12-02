import type { MetricRow, MetricUnit, NamespaceOwner, ServiceUse } from "@ployz/sdk";
import { bytesText } from "./metric-chart-data";
import { servicePoints, type MetricRow as StoreRow } from "./metrics-history";
import type { Gap, Sample, ServerMetrics, ServiceMetrics } from "./metrics-model";
import type { SeriesWindow } from "./metrics-series";

/** A newest bucket older than this many steps is history, not the current value. */
export const FRESH_STEPS = 3;

const show = (unit: MetricUnit, value: number): string => {
  switch (unit) {
    case "cores": return `${value.toFixed(2)} vCPU`;
    case "share": return `${(value * 100).toFixed(0)}%`;
    case "bytes": return bytesText(value);
    case "bytes_per_second": return `${bytesText(value)}/s`;
  }
};

/** `nowAt` is the only bucket a NOW may come from. */
type Line = { readonly label: string; readonly unit: MetricUnit; readonly samples: readonly Sample[]; readonly of?: readonly Sample[]; readonly nowAt?: number };

/** A metric with no reading has none of now, avg and peak: it is not measured, never zero. */
function row({ label, unit, samples, of, nowAt }: Line, freshSince: number): MetricRow {
  const last = samples.at(-1);
  if (last === undefined) return { metric: label, now: null, avg: null, peak: null };
  const values = samples.map((sample) => sample.value);
  const fresh = last.at >= freshSince && (nowAt === undefined || last.at === nowAt);
  const limit = fresh ? of?.find((sample) => sample.at === last.at) : undefined;
  const now = !fresh ? null : limit === undefined ? show(unit, last.value) : `${show(unit, last.value)} / ${show(unit, limit.value)}`;
  const avg = values.reduce((sum, value) => sum + value, 0) / values.length;
  const peak = Math.max(...values);
  return {
    metric: label, now, avg: show(unit, avg), peak: show(unit, peak),
    raw: { unit, now: fresh ? last.value : null, limit: limit?.value ?? null, avg, peak },
  };
}

/** A silent Server has no reading of now, however wide its buckets are. */
const freshSince = (until: number, stepMs: number | null, silent: boolean) => (silent ? Number.POSITIVE_INFINITY : until - FRESH_STEPS * (stepMs ?? 0));

const rowsOf = (lines: readonly Line[], until: number, stepMs: number | null, silent: boolean): MetricRow[] =>
  lines.every((line) => line.samples.length === 0) ? [] : lines.map((line) => row(line, freshSince(until, stepMs, silent)));

/**
 * The Service's table, summed over its Servers. Empty when no Server reported a reading in the range. `silent` is
 * whether the range reaches the present with no reading in the last minute, which leaves NOW unmeasured.
 */
export function serviceRows(metrics: ServiceMetrics, until: number, silent = false): MetricRow[] {
  const { all } = metrics;
  return rowsOf([
    { label: "CPU", unit: "cores", samples: all.cpu },
    { label: "Memory", unit: "bytes", samples: all.memory, of: all.memoryLimit },
    { label: "Net in", unit: "bytes_per_second", samples: all.netIn },
    { label: "Net out", unit: "bytes_per_second", samples: all.netOut },
    { label: "Disk read", unit: "bytes_per_second", samples: all.diskRead },
    { label: "Disk write", unit: "bytes_per_second", samples: all.diskWrite },
  ], until, metrics.stepMs, silent);
}

export function serverRows(metrics: ServerMetrics, until: number, silent = false): MetricRow[] {
  const nowAt = metrics.disk.at(-1)?.at;
  const disk = (pick: (sample: ServerMetrics["disk"][number]) => number | undefined): Sample[] =>
    metrics.disk.flatMap((sample) => { const value = pick(sample); return value === undefined ? [] : [{ at: sample.at, value }]; });
  return rowsOf([
    { label: "CPU", unit: "share", samples: metrics.cpu },
    { label: "Memory", unit: "bytes", samples: metrics.memoryUsed, of: metrics.memoryTotal },
    ...metrics.interfaces.flatMap((entry) => [
      { label: `Net ${entry.name} in`, unit: "bytes_per_second", samples: entry.netIn } satisfies Line,
      { label: `Net ${entry.name} out`, unit: "bytes_per_second", samples: entry.netOut } satisfies Line,
    ]),
    { label: "Disk", unit: "bytes", samples: disk((sample) => sample.total - sample.free), of: disk((sample) => sample.total) },
    { label: "Volumes", unit: "bytes", samples: disk((sample) => sample.volumes), nowAt },
    { label: "Mirrors", unit: "bytes", samples: disk((sample) => sample.mirrors), nowAt },
    { label: "Images", unit: "bytes", samples: disk((sample) => sample.images), nowAt },
    { label: "Build cache", unit: "bytes", samples: disk((sample) => sample.buildCache), nowAt },
    { label: "Logs and metrics", unit: "bytes", samples: disk((sample) => sample.logsAndMetrics), nowAt },
    { label: "System logs", unit: "bytes", samples: disk((sample) => sample.systemLogs), nowAt },
    { label: "Other", unit: "bytes", samples: disk((sample) => sample.other), nowAt },
  ], until, metrics.stepMs, silent);
}

/** A row of `readMachineServiceRows`: one Service's series on one Server. */
export type ServiceUseRow = StoreRow & { readonly namespace: string; readonly service: string };

/**
 * Each Service's newest CPU and memory on one Server, most memory first. A Service with no reading in the last
 * `FRESH_STEPS` buckets doesn't run there now, so it is left out, and a silent Server has no Service running now.
 */
export function serviceUses(
  rows: readonly ServiceUseRow[], window: SeriesWindow, stepMs: number, silent: boolean, owners: ReadonlyMap<string, NamespaceOwner>,
): ServiceUse[] {
  const since = freshSince(window.to, stepMs, silent);
  const services = new Map<string, { readonly namespace: string; readonly service: string; readonly rows: ServiceUseRow[] }>();
  for (const row of rows) {
    const key = `${row.namespace}/${row.service}`;
    const found = services.get(key) ?? { namespace: row.namespace, service: row.service, rows: [] };
    found.rows.push(row);
    services.set(key, found);
  }
  const uses = [...services.values()].flatMap(({ namespace, service, rows: serviceRows }): ServiceUse[] => {
    const fresh = servicePoints(serviceRows, window, stepMs).filter((point) => point.at >= since);
    const cpu = fresh.filter((point) => point.cpu !== undefined).at(-1)?.cpu ?? null;
    const memory = fresh.filter((point) => point.memory !== undefined).at(-1)?.memory ?? null;
    if (cpu === null && memory === null) return [];
    const owner = owners.get(namespace);
    return [{ namespace, ...(owner !== undefined && { owner }), service, cpu, memory }];
  });
  return uses.sort((left, right) => (right.memory ?? -1) - (left.memory ?? -1) || `${left.namespace}/${left.service}`.localeCompare(`${right.namespace}/${right.service}`));
}

const span = (ms: number): string => {
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86_400)}d`;
};

export function gapNotes(gaps: readonly Gap[]): string[] {
  const total = gaps.reduce((sum, gap) => sum + (gap.to - gap.from), 0);
  return total <= 0 ? [] : [`No readings for ${span(total)} of the range.`];
}
