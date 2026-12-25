import { createFileRoute } from "@tanstack/react-router";
import { historyStatus } from "#/routes/api/runtime/-logs.handler";
import { apiRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/runtime/log-history-status")({
  server: { handlers: apiRoute({ GET: ({ request }) => historyStatus(request) }) },
});
