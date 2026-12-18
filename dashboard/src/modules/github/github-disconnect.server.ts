import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { listGithubInstallationsForOrganization, unlinkGithubInstallation } from "#/modules/github/github.repository";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { AppConfig } from "#/server/config.server";
import { NotFound } from "#/server/public-error";

/**
 * Disconnect, from Organization › GitHub or `ployz github disconnect LOGIN`: the Organization lets go of the GitHub
 * account it links by that login (a `manage` call), so nothing new reads through it. Other Organizations linked to the
 * installation keep it. Uninstalling the App happens on GitHub.
 */
export const disconnectGithub = Effect.fn("GithubCli.disconnect")(function* (actor: Actor, organizationSlug: string, login: string) {
  const { origins } = (yield* AppConfig).github;
  const { organization } = yield* requireAccess(actor, organizationSlug, "github:connect");
  const installation = (yield* listGithubInstallationsForOrganization(organization.id))
    .find((linked) => linked.accountLogin.toLowerCase() === login.toLowerCase());
  if (installation === undefined) return yield* new NotFound({ message: `No GitHub account ${login} in this Organization.` });
  yield* unlinkGithubInstallation({ organizationId: organization.id, installationId: installation.installationId });
  const settings = installation.accountType === "Organization"
    ? `${origins.web}/organizations/${installation.accountLogin}/settings/installations/${installation.installationId}`
    : `${origins.web}/settings/installations/${installation.installationId}`;
  return { disconnected: { id: installation.installationId, account: installation.accountLogin }, uninstall_url: settings };
});
