import { createFileRoute } from "@tanstack/react-router";
import { historyServices } from "#/routes/api/runtime/-logs.handler";
import { apiRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/runtime/log-history-services")({
  server: { handlers: apiRoute({ GET: ({ request }) => historyServices(request) }) },
});
