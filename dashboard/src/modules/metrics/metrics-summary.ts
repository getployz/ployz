import type { MetricRow, MetricUnit } from "@ployz/sdk";
import { bytesText } from "./metric-chart-data";
import type { Gap, Sample, ServerMetrics, ServiceMetrics } from "./metrics-model";

/** A newest bucket older than this many steps is history, not the current value. */
const FRESH_STEPS = 3;

const show = (unit: MetricUnit, value: number): string => {
  switch (unit) {
    case "cores": return `${value.toFixed(2)} vCPU`;
    case "share": return `${(value * 100).toFixed(0)}%`;
    case "bytes": return bytesText(value);
    case "bytes_per_second": return `${bytesText(value)}/s`;
  }
};

type Line = { readonly label: string; readonly unit: MetricUnit; readonly samples: readonly Sample[]; readonly of?: readonly Sample[] };

/** A metric with no reading has none of now, avg and peak: it is not measured, never zero. */
function row({ label, unit, samples, of }: Line, freshSince: number): MetricRow {
  const last = samples.at(-1);
  if (last === undefined) return { metric: label, now: null, avg: null, peak: null };
  const values = samples.map((sample) => sample.value);
  const fresh = last.at >= freshSince;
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
    { label: "Volumes", unit: "bytes", samples: disk((sample) => sample.volumes) },
    { label: "Mirrors", unit: "bytes", samples: disk((sample) => sample.mirrors) },
    { label: "Logs and metrics", unit: "bytes", samples: disk((sample) => sample.logsAndMetrics) },
    { label: "Other", unit: "bytes", samples: disk((sample) => sample.other) },
  ], until, metrics.stepMs, silent);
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
