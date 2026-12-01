import { Effect } from "effect";
import { missingRefusal, type CliRoutes } from "#/modules/commands/cli-call.server";
import { approvalUrl } from "#/modules/proposals/proposal-link.server";
import { askedStanding } from "#/modules/proposals/proposals.server";
import { AppConfig } from "#/server/config.server";

/** A Deploy, redeploy or other call the CLI can't run itself follows its proposal here until a person approves or denies it. Only the credential that asked reads it. */
export const proposalsCliRoutes = {
  "GET proposals/:id": ({ caller, id }) =>
    Effect.gen(function* () {
      const proposal = yield* askedStanding(caller, id ?? "");
      if (proposal === undefined || id === undefined) return missingRefusal(`No proposal is named ${id}.`);
      const { app } = yield* AppConfig;
      return { proposal: { ...proposal, url: approvalUrl(app.url, caller.organization.slug, id) } };
    }),
} satisfies CliRoutes;
