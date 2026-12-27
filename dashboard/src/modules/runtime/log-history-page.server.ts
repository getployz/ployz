import "@tanstack/react-start/server-only";
import { and, eq, isNotNull } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { organizationMachine } from "#/modules/machines/tables";
import { clickhouseEndpoint } from "#/modules/observe-store/clickhouse.server";
import { organizationSlugSchema } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";
import { Forbidden } from "#/server/public-error";
import { readLogPage } from "./agent-stored-logs.server";
import type { ContainerLogRow } from "./container-log.collection";
import { authorizeLogs, logNamespace, type LogSearch, logSearchSchema } from "./container-logs.server";
import { type LogHistoryRow, logHistoryCursor, readLogServices } from "./log-history.server";
import { logLevel } from "./log-level";

const HISTORY_PAGE = 500;
const MAX_SEARCH_LENGTH = 200;

/** The newest page of an Environment's stored lines, or the one behind `cursor`, optionally those holding `contains`. */
export const logHistorySchema = Schema.Struct({
  ...logSearchSchema.fields,
  cursor: Schema.optional(logHistoryCursor),
  contains: Schema.optional(Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(MAX_SEARCH_LENGTH))),
  /** One Service of the Environment, by its runtime name. */
  service: Schema.optional(Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(200))),
}).annotate({ parseOptions: { onExcessProperty: "error" } });

export const historyStatusSchema = Schema.Struct({ organizationSlug: organizationSlugSchema });

const historyRow = (row: LogHistoryRow, machineName: string): ContainerLogRow => ({
  id: `${row.machineId}/${row.containerId}/${row.timestamp}/h${row.hash}`, timestamp: row.timestamp,
  machineId: row.machineId, machineName, containerId: row.containerId, serviceName: row.serviceName,
  channel: row.stream, level: logLevel(row.message), message: row.message,
});

const authorizeHistory = Effect.fn("Runtime.authorizeHistory")(function* (request: Request, organizationSlug: string) {
  const { organizationId, shown } = yield* authorizeLogs(request, organizationSlug);
  if (!shown) return yield* new Forbidden({ message: "This Organization doesn't show its container logs to Ployz support." });
  return organizationId;
});

export const readHistoryPage = Effect.fn("Runtime.readHistoryPage")(function* (request: Request, input: typeof logHistorySchema.Type) {
  const organizationId = yield* authorizeHistory(request, input.organizationSlug);
  const namespace = yield* logNamespace(input);
  const endpoint = yield* clickhouseEndpoint;
  if (endpoint === undefined) return { rows: [], failures: [], cursor: null };
  const page = yield* readLogPage(endpoint, { organizationId, namespace, serviceName: input.service, search: input.contains }, { limit: HISTORY_PAGE, cursor: input.cursor });
  return { rows: page.rows.map(({ row, machineName }) => historyRow(row, machineName)), failures: [], cursor: page.cursor };
});

/** The Services of an Environment that Cloud holds lines for, removed ones too. */
export const readHistoryServices = Effect.fn("Runtime.readHistoryServices")(function* (request: Request, search: LogSearch) {
  const organizationId = yield* authorizeHistory(request, search.organizationSlug);
  const namespace = yield* logNamespace(search);
  const endpoint = yield* clickhouseEndpoint;
  if (endpoint === undefined) return { services: [] };
  return { services: yield* readLogServices(endpoint, { organizationId, namespace }) };
});

/**
 * Whether this Cloud keeps log history, and when each Server that has sent anything last did, by Cloud's own clock
 * (`now`) so the viewer's clock can't make a Server look quiet.
 */
export const readHistoryStatus = Effect.fn("Runtime.readHistoryStatus")(function* (request: Request, organizationSlug: string) {
  const organizationId = yield* authorizeHistory(request, organizationSlug);
  if ((yield* clickhouseEndpoint) === undefined) return { history: false, now: Date.now(), machines: [] };
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ machineId: organizationMachine.machineId, seenAt: organizationMachine.observeSeenAt })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), isNotNull(organizationMachine.observeSeenAt)));
  return { history: true, now: Date.now(), machines: rows.flatMap((row) => row.seenAt === null ? [] : [{ machineId: row.machineId, seenAt: row.seenAt.getTime() }]) };
});
