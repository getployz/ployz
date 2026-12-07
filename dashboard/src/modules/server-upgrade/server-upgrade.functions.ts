import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import { runCommand } from "#/modules/commands/commands.server";
import {
  ChannelPointer,
  RequestServerUpgradeInput,
  SetServerUpgradeSettingsInput,
} from "#/modules/server-upgrade/server-upgrade";
import {
  channelRelease,
  listLatestServerUpgrades,
} from "#/modules/server-upgrade/server-upgrade.server";
import { requestServerUpgrade } from "#/modules/operations/operations.server";
import { Validation } from "#/server/public-error";
import { authenticated, callerMiddleware, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const listLatestServerUpgradesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, listLatestServerUpgrades(context.actor, data)));

/** A null line reads the unscoped stable pointer, only for the new-major-line notice. */
export const readChannelReleaseServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ChannelPointer))
  .handler(({ context, data }) => runActor(context, channelRelease(data.channel, data.line)));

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
