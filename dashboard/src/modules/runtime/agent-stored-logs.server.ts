import "@tanstack/react-start/server-only";
import type { Moment, StoredLine, StoredLogsAnswer, StoredLogsQuery } from "@ployz/sdk";
import { Effect } from "effect";
import { clickhouseEndpoint } from "#/modules/observe-store/clickhouse.server";
import { cursorBefore, cursorOf } from "./log-history.server";
import { readLogPage } from "./log-history-page.server";
import { logLevel } from "./log-level";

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
