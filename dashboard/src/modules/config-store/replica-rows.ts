import type { JsonValue } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { asRecord } from "#/lib/json";

/**
 * One line of a Service's replicas: how many run where. Where is a region, and optionally a pool, labels a Server must
 * have and labels it must not have, as the Engine's replica row reads them.
 */
export type ReplicaRow = {
  readonly region: string;
  readonly pool?: string;
  readonly labels?: Readonly<Record<string, string>>;
  readonly without?: readonly string[];
  readonly count: number;
};

/** Whether `row` says more than a region: a pool or labels, which only the rows form can say. */
const narrowed = (row: ReplicaRow) => row.pool !== undefined || Object.keys(row.labels ?? {}).length > 0 || (row.without?.length ?? 0) > 0;

/** A row's where as people read it: `eu`, `eu · boat`, `eu · disk=nvme · !spot`. */
export function whereText(row: Omit<ReplicaRow, "count">): string {
  return [
    row.region,
    ...(row.pool === undefined ? [] : [row.pool]),
    ...Object.entries(row.labels ?? {}).map(([key, value]) => `${key}=${value}`),
    ...(row.without ?? []).map((key) => `!${key}`),
  ].join(" · ");
}

/** The pool label a Server carries; a pooled Server runs only rows that name its pool. */
export const POOL = "pool";

/**
 * Whether a Server with `labels` in `region` takes `row`'s replicas, as the Engine's placement reads it: same region, the
 * pool the row names or none when it names none, every label of the row (values without case), and none it is without.
 */
export function admits(row: Omit<ReplicaRow, "count">, server: { readonly region: string; readonly labels: Readonly<Record<string, string>> }): boolean {
  if (server.region.toLowerCase() !== row.region.toLowerCase()) return false;
  if ((server.labels[POOL]?.toLowerCase() ?? undefined) !== row.pool?.toLowerCase()) return false;
  if (Object.entries(row.labels ?? {}).some(([key, value]) => server.labels[key]?.toLowerCase() !== value.toLowerCase())) return false;
  return !(row.without ?? []).some((key) => key in server.labels);
}

/** A row as the Engine's rows form writes it; one with no region runs in the Environment's. */
const AuthoredRows = Schema.NonEmptyArray(Schema.Struct({
  region: Schema.optionalKey(Schema.String),
  pool: Schema.optionalKey(Schema.String),
  labels: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)),
  without: Schema.optionalKey(Schema.Array(Schema.String)),
  count: Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)),
}));

/** The rows of a `replicas` list, or null when it isn't one. */
function listRows(value: JsonValue, home: string): ReplicaRow[] | null {
  const rows = Schema.decodeUnknownOption(AuthoredRows)(value);
  if (Option.isNone(rows)) return null;
  return rows.value.map(({ region, pool, labels, without, count }) => ({
    region: region ?? home,
    ...(pool !== undefined && { pool }),
    ...(labels !== undefined && Object.keys(labels).length > 0 && { labels }),
    ...(without !== undefined && without.length > 0 && { without }),
    count,
  }));
}

/** The most replicas a Service runs in all, whatever the regions: the Engine's own limit. */
export const REPLICAS_MAX = 50;

const isCount = (value: JsonValue): value is number => typeof value === "number" && Number.isInteger(value) && value >= 0;

/** A `replicas` value that names its regions, as a row per region in key order. Null for a bare count or one unreadable. */
function namedRows(value: JsonValue): ReplicaRow[] | null {
  const map = Array.isArray(value) ? null : asRecord(value);
  if (map === null) return null;
  const rows = Object.keys(map).sort().flatMap((region) => {
    const count = map[region];
    return count !== undefined && isCount(count) ? [{ region, count }] : [];
  });
  return rows.length > 0 ? rows : null;
}

/**
 * The rows a `replicas` value reads as. A bare count runs in the Environment's region (`home`). A map has a row per
 * region. Unreadable reads as one replica.
 */
export function replicaRows(value: JsonValue, home: string): ReplicaRow[] {
  if (isCount(value)) return [{ region: home, count: value }];
  return listRows(value, home) ?? namedRows(value) ?? [{ region: home, count: 1 }];
}

const sameRows = (a: readonly ReplicaRow[], b: readonly ReplicaRow[]) =>
  a.length === b.length && a.every((row, at) => b[at] !== undefined && whereText(row) === whereText(b[at]) && row.count === b[at].count);

/** A row as the Engine's rows form writes it, each field only when it says something. */
const rowValue = (row: ReplicaRow): JsonValue => ({
  region: row.region,
  ...(row.pool !== undefined && { pool: row.pool }),
  ...(Object.keys(row.labels ?? {}).length > 0 && { labels: { ...row.labels } }),
  ...((row.without?.length ?? 0) > 0 && { without: [...(row.without ?? [])] }),
  count: row.count,
});

/**
 * The `replicas` value that says `rows`, from what is true now: `current` as the next Deploy has it, `deployed` as the
 * Service last ran with it. Rows that say what was deployed write the deployed value as it was, which stages nothing.
 * Otherwise a value that names its regions keeps naming them, so a later change of the Environment's region doesn't move
 * it. A bare count stays bare while its one row is in the Environment's region.
 */
export function replicaValue(rows: readonly ReplicaRow[], home: string, current: JsonValue, deployed: JsonValue): JsonValue {
  if ((isCount(deployed) || namedRows(deployed) !== null || listRows(deployed, home) !== null) && sameRows(rows, replicaRows(deployed, home))) return deployed;
  if (rows.some(narrowed) || new Set(rows.map(({ region }) => region)).size < rows.length) return rows.map(rowValue);
  const [only] = rows;
  if (rows.length === 1 && only !== undefined && only.region === home && namedRows(current) === null) return only.count;
  return Object.fromEntries(rows.map(({ region, count }) => [region, count]));
}

/** `value` lowered to one replica, in the region it names so it doesn't come to follow the Environment's. Null when it names other than one. */
export function oneReplica(value: JsonValue): JsonValue {
  if (Array.isArray(value)) {
    const live = listRows(value, "")?.filter(({ count }) => count > 0) ?? [];
    const [only, ...others] = live;
    return only !== undefined && others.length === 0 ? [rowValue({ ...only, count: 1 })] : null;
  }
  const regions = namedRows(value)?.flatMap(({ region, count }) => (count > 0 ? [region] : []));
  if (regions === undefined) return 1;
  const [only, ...others] = regions;
  return only !== undefined && others.length === 0 ? { [only]: 1 } : null;
}

/** How many replicas a Service's `replicas` asks for across its regions. Null when it doesn't say. */
export function desiredReplicas(value: JsonValue | undefined): number | null {
  if (value === undefined) return null;
  if (isCount(value)) return value;
  return (listRows(value, "") ?? namedRows(value))?.reduce((sum, row) => sum + row.count, 0) ?? null;
}

/** The value as Details words it: `fsn 2`, `fsn 2 · syd 1`, or `eu · boat 3, eu 1`. A bare count names the Environment's region. */
function replicaText(value: JsonValue, home: string): string {
  if (value === null) return "";
  const rows = replicaRows(value, home);
  return rows.map((row) => `${whereText(row)} ${row.count}`).join(rows.some(narrowed) ? ", " : " · ");
}

/**
 * A change of `replicas` as Details and Versions word it, each side in the Environment's region as it was then
 * (`homes`): `fsn 2 → fsn 2 · syd 1`. Where a bare count came to name the region it already ran in, both sides would
 * read the same, so the count stays bare: `2 → fsn 2`.
 */
export function replicaChange(before: JsonValue, after: JsonValue, homes: readonly [string, string]): [string, string] {
  const [was, now] = [replicaText(before, homes[0]), replicaText(after, homes[1])];
  if (was !== now || before === null || after === null) return [was, now];
  return [isCount(before) ? String(before) : was, isCount(after) ? String(after) : now];
}
