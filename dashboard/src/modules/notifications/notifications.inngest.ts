import type { PloyzInngest } from "#/modules/inngest/client";
import { sweepExpiredNotifications } from "#/modules/notifications/notifications.server";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";

/** Every 5 minutes: resolve active notifications whose quiet-window `auto_resolve_at` has passed. */
export const createSweepExpiredNotifications = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    { id: "sweep-expired-notifications", retries: 1, triggers: [{ cron: "*/5 * * * *" }], concurrency: [{ limit: 1 }] },
    async ({ step }) => ({ resolved: await step.run("sweep", () => runEffect(sweepExpiredNotifications(new Date()))) }),
  );
