import { createFileRoute } from "@tanstack/react-router";
import { CliPasskeysInput, cliPasskeys } from "#/modules/passkeys/passkeys.server";
import { handleOrganizationCliRequest } from "#/routes/api/cli/-handlers";
import { cliRoute } from "#/server/api-route";

/** `ployz server add`, `ployz device approve` and the CLI's nudge: your passkeys, and what your Servers trust. */
export const Route = createFileRoute("/api/cli/passkeys")({
  server: {
    handlers: cliRoute({ POST: ({ request }) => handleOrganizationCliRequest(request, CliPasskeysInput, cliPasskeys) }),
  },
});
