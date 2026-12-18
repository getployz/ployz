import { createFileRoute } from "@tanstack/react-router";
import { CliKeyRemovalsInput, cliKeyRemovals } from "#/modules/key-removal/key-removal.server";
import { handleOrganizationCliRequest } from "#/routes/api/cli/-handlers";
import { cliRoute } from "#/server/api-route";

export const Route = createFileRoute("/api/cli/key-removals")({
  server: {
    handlers: cliRoute({ POST: ({ request }) => handleOrganizationCliRequest(request, CliKeyRemovalsInput, cliKeyRemovals) }),
  },
});
