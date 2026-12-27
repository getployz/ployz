import "@tanstack/react-start/server-only";
import type { Moment, StoredLine, StoredLogsAnswer, StoredLogsQuery } from "@ployz/sdk";
import { and, eq, isNotNull } from "drizzle-orm";
import { Effect } from "effect";
import { organizationMachine } from "#/modules/machines/tables";
import { type ClickhouseEndpoint, clickhouseEndpoint } from "#/modules/observe-store/clickhouse.server";
import { Database } from "#/server/database.server";
import { cursorBefore, cursorOf, type LogHistoryScope, readLogHistory } from "./log-history.server";
import { logLevel } from "./log-level";

const organizationMachineNames = Effect.fn("Runtime.historyOrganizationMachineNames")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ machineId: organizationMachine.machineId, machineName: organizationMachine.machineName })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), isNotNull(organizationMachine.machineName)));
  return new Map<string, string>(rows.flatMap((row) => row.machineName === null ? [] : [[row.machineId, row.machineName] as const]));
});

/** The newest page of `scope`'s stored lines, or the one behind `cursor`, each with its Machine's name. */
export const readLogPage = Effect.fn("Runtime.readLogPage")(function* (
  endpoint: ClickhouseEndpoint,
  scope: LogHistoryScope,
  paging: { readonly limit: number; readonly cursor?: string | undefined },
) {
  const [page, names] = yield* Effect.all([
    readLogHistory(endpoint, scope, paging),
    organizationMachineNames(scope.organizationId),
  ], { concurrency: "unbounded" });
  return {
    rows: page.rows.map((row) => ({ row, machineName: names.get(row.machineId) ?? row.machineId })),
    cursor: page.cursor,
  };
});

const NANOS = 1_000_000_000n;
const FILTERED_PAGE = 500;
const FILTERED_PAGES = 4;

const nanosAt = (moment: Moment, now: number) =>
  BigInt(moment.kind === "at" ? moment.at : Math.floor(now / 1000) - moment.minutes * 60) * NANOS;

export const answerStoredLogs = Effect.fn("Runtime.answerStoredLogs")(function* (organizationId: string, query: StoredLogsQuery, now: number) {
  const endpoint = yield* clickhouseEndpoint;
  if (endpoint === undefined) return null;
  const since = query.since === null ? null : nanosAt(query.since, now);
  const scope = {
    organizationId, namespace: query.namespace, serviceName: query.service ?? undefined, machineId: query.server?.machine, search: query.search ?? undefined,
  };
  const filtered = query.levels.length > 0;
  const lines: StoredLine[] = [];
  let cursor = query.cursor ?? (query.before === null ? undefined : cursorBefore(nanosAt(query.before, now)));
  for (let page = 0; page < (filtered ? FILTERED_PAGES : 1); page++) {
    const read = yield* readLogPage(endpoint, scope, { limit: filtered ? FILTERED_PAGE : query.lines + 1, cursor });
    for (const { row, machineName } of read.rows) {
      const at = BigInt(row.timestamp);
      if (since !== null && at < since) return { lines, older: { kind: "none" } } satisfies StoredLogsAnswer;
      if (filtered && !query.levels.includes(logLevel(row.message))) continue;
      if (lines.length === query.lines) return { lines, older: { kind: "matching" } } satisfies StoredLogsAnswer;
      lines.push({ at: Number(at / NANOS), server: machineName, service: row.serviceName, text: row.message, cursor: cursorOf(row) });
    }
    if (read.cursor === null) return { lines, older: { kind: "none" } } satisfies StoredLogsAnswer;
    cursor = read.cursor;
  }
  return { lines, older: cursor === undefined ? { kind: "none" } : { kind: "unsearched", cursor } } satisfies StoredLogsAnswer;
});
