import type { PloyzInngest } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { sweepServiceDomainNotifications } from "#/modules/cluster-domain/domain-attention-notifications.server";
import { sweepServerDiskSpace } from "#/modules/machines/server-disk-space-notifications.server";
import { sweepSilentServers } from "#/modules/machines/server-offline-notifications.server";
import { mailOpenedIncident } from "#/modules/notifications/incident-mail.server";
import { notificationOpened } from "#/modules/notifications/notifications.events";
import { sweepExpiredNotifications } from "#/modules/notifications/notifications.server";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";

/** Domain attention asks each Cluster with routes for its certificates, so it runs on every third sweep: every 15 minutes. */
const sweepsDomains = (now: Date) => now.getUTCMinutes() % 15 < 5;

export const createSweepExpiredNotifications = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    { id: "sweep-expired-notifications", retries: 1, triggers: [{ cron: "*/5 * * * *" }], concurrency: [{ limit: 1 }] },
    async ({ step }) => {
      const now = new Date();
      const resolved = await step.run("sweep", () => runEffect(sweepExpiredNotifications(now)));
      const offline = await step.run("sweep-silent-servers", () => runEffect(sweepSilentServers(now)));
      const domains = sweepsDomains(now)
        ? await step.run("sweep-service-domains", () => runEffect(sweepServiceDomainNotifications(now)))
        : null;
      return { resolved, offline, domains };
    },
  );

/** Its own function: a slow ClickHouse must not hold back the other sweeps. */
export const createSweepServerDiskSpace = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    { id: "sweep-server-disk-space", retries: 1, triggers: [{ cron: "*/5 * * * *" }], concurrency: [{ limit: 1 }] },
    async ({ step }) => await step.run("sweep", () => runEffect(sweepServerDiskSpace(new Date()))),
  );

export const createMailOpenedIncident = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    { id: "mail-opened-incident", retries: 3, triggers: [{ event: notificationOpened.eventType }] },
    async ({ event, step }) => {
      const { notificationId } = requiredEventData(notificationOpened)(event);
      return await step.run("mail", () => runEffect(mailOpenedIncident(notificationId, new Date())));
    },
  );
