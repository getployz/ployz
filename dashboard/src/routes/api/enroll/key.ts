import { createFileRoute } from "@tanstack/react-router";
import { handleInstallKey } from "#/routes/api/enroll/-handlers";
import { apiRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/enroll/key")({
  server: {
    handlers: apiRoute({ POST: ({ request }) => handleInstallKey(request) }),
  },
});
