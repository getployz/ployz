import { createFileRoute } from "@tanstack/react-router";
import { containerLogs, historyPage } from "#/routes/api/runtime/-logs.handler";
import { apiRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/runtime/logs")({
  server: { handlers: apiRoute({ GET: ({ request }) => containerLogs(request), POST: ({ request }) => historyPage(request) }) },
});
