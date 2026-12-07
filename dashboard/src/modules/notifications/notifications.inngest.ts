import type { PloyzInngest } from "#/modules/inngest/client";
import { sweepSilentServers } from "#/modules/machines/server-offline-notifications.server";
import { sweepExpiredNotifications } from "#/modules/notifications/notifications.server";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";

export const createSweepExpiredNotifications = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    { id: "sweep-expired-notifications", retries: 1, triggers: [{ cron: "*/5 * * * *" }], concurrency: [{ limit: 1 }] },
    async ({ step }) => {
      const now = new Date();
      const resolved = await step.run("sweep", () => runEffect(sweepExpiredNotifications(now)));
      const offline = await step.run("sweep-silent-servers", () => runEffect(sweepSilentServers(now)));
      return { resolved, offline };
    },
  );
