import { createFileRoute } from "@tanstack/react-router";
import { handleInstallCode } from "#/routes/api/enroll/-handlers";
import { apiRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/enroll/code")({
  server: {
    handlers: apiRoute({ POST: ({ request }) => handleInstallCode(request) }),
  },
});
