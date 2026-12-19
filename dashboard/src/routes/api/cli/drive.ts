import { createFileRoute } from "@tanstack/react-router";
import { HandOffInput, handOffSignedPlan } from "#/modules/driver/drive.server";
import { handleOrganizationCliRequest } from "#/routes/api/cli/-handlers";
import { cliRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/cli/drive")({
  server: {
    handlers: cliRoute({ POST: ({ request }) => handleOrganizationCliRequest(request, HandOffInput, handOffSignedPlan) }),
  },
});
