import type { PloyzInngest } from "#/modules/inngest/client";
import { serverAccessRetireRequested } from "#/modules/machines/machines.events";
import { retireServerAccess } from "#/modules/machines/server-access.server";
import { deliverKeyRemovals } from "#/modules/key-removal/key-removal.server";
import { runInngestEffect } from "#/modules/inngest/run.server";

/**
 * When a member leaves an Organization, and every 5 minutes: revoke device holders whose credential expired or whose
 * user left the Organization, retry the Clears Servers haven't confirmed, and hand signed removals of a former member's
 * keys to the Servers that haven't removed them.
 */
export const createRetireServerAccess = (inngest: PloyzInngest) =>
  inngest.createFunction(
    {
      id: "retire-server-access",
      retries: 3,
      triggers: [{ cron: "*/5 * * * *" }, { event: serverAccessRetireRequested.eventType }],
      concurrency: [{ limit: 1 }],
    },
    async ({ step }) => {
      await step.run("retire-server-access", () => runInngestEffect(retireServerAccess()));
      await step.run("deliver-key-removals", () => runInngestEffect(deliverKeyRemovals()));
    },
  );
