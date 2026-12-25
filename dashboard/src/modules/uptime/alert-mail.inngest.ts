import type { Effect } from "effect";
import type { PloyzInngest } from "#/modules/inngest/client";
import { sendUptimeAlerts } from "#/modules/uptime/alert-mail.server";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";

type AlertEffectRunner = EffectRunner<Effect.Services<ReturnType<typeof sendUptimeAlerts>>>;

/** Each minute, mail the uptime alerts the control plane wrote to uptime_alert. */
export const createSendUptimeAlerts = (inngest: PloyzInngest, runEffect: AlertEffectRunner = runInngestEffect) =>
  inngest.createFunction(
    {
      id: "send-uptime-alerts",
      retries: 3,
      triggers: [{ cron: "* * * * *" }],
      concurrency: [{ limit: 1 }],
    },
    async ({ step }) => step.run("send-pending-alerts", () => runEffect(sendUptimeAlerts(new Date()))),
  );
