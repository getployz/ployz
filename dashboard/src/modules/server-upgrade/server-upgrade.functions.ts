import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import { runCommand } from "#/modules/commands/commands.server";
import {
  RequestServerUpgradeInput,
  SetServerUpgradeSettingsInput,
} from "#/modules/server-upgrade/server-upgrade";
import {
  listChannelReleases,
  listLatestServerUpgrades,
} from "#/modules/server-upgrade/server-upgrade.server";
import { requestServerUpgrade } from "#/modules/operations/operations.server";
import { Validation } from "#/server/public-error";
import { authenticated, callerMiddleware, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const listLatestServerUpgradesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, listLatestServerUpgrades(context.actor, data)));

export const listChannelReleasesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, listChannelReleases(context.actor, data)));

export const requestServerUpgradeServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(RequestServerUpgradeInput)])
  .handler(({ context, data }) => runActor(context, requestServerUpgrade(context.caller, data)));

export const setServerUpgradeSettingsServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(SetServerUpgradeSettingsInput)])
  .handler(({ context, data: { organizationSlug: _, ...change } }) => runActor(context, Effect.gen(function* () {
    const { caller } = context;
    const ran = yield* runCommand(caller, "server_upgrade_policy_set", change, { approved: null, key: null });
    if (!ran.ok) return yield* new Validation({ message: ran.refusal.message, userFacing: true });
    return { id: caller.organization.id, ...ran.output };
  })));
