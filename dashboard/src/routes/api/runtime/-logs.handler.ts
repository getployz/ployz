import { Effect } from "effect";
import { containerLogResponse, hiddenLogResponse, offlineLogResponse, whileLogsShown } from "#/modules/runtime/container-log-events.server";
import { authorizeLogs, logSearchSchema, openContainerLogs } from "#/modules/runtime/container-logs.server";
import { historyStatusSchema, logHistorySchema, readHistoryPage, readHistoryServices, readHistoryStatus } from "#/modules/runtime/log-history-page.server";
import { decodeJsonBody, decodeSearch } from "#/server/api-route";
import { Validation } from "#/server/public-error";

const invalidSelection = () => new Validation({ message: "Invalid log selection." });
const privately = <Body>(body: Body) => Response.json(body, { headers: { "Cache-Control": "private, no-store" } });

export const containerLogs = Effect.fn("Runtime.containerLogs")(function* (request: Request) {
  const search = yield* decodeSearch(logSearchSchema, request, invalidSelection());
  const result = yield* openContainerLogs(request, search);
  if (result.type === "offline") return offlineLogResponse(request);
  if (result.type === "hidden") return hiddenLogResponse(request);
  const shown = authorizeLogs(request, search.organizationSlug).pipe(Effect.map((now) => now.shown));
  const run = Effect.runPromiseWith(yield* Effect.context<Effect.Services<typeof shown>>());
  return containerLogResponse(request, whileLogsShown(result.events, () => run(shown)), () => run(result.close));
});

export const historyPage = Effect.fn("Runtime.historyPage")(function* (request: Request) {
  const input = yield* decodeJsonBody(logHistorySchema, request, invalidSelection());
  return privately(yield* readHistoryPage(request, input));
});

export const historyServices = Effect.fn("Runtime.historyServices")(function* (request: Request) {
  const search = yield* decodeSearch(logSearchSchema, request, invalidSelection());
  return privately(yield* readHistoryServices(request, search));
});

export const historyStatus = Effect.fn("Runtime.historyStatus")(function* (request: Request) {
  const { organizationSlug } = yield* decodeSearch(historyStatusSchema, request, invalidSelection());
  return privately(yield* readHistoryStatus(request, organizationSlug));
});
