import type { Effect } from "effect";
import type { PloyzInngest } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { uptimeReconcileRequested } from "#/modules/uptime/reconcile-checks.events";
import { listCheckedOrganizationIds, reconcileUptimeChecks } from "#/modules/uptime/reconcile-checks.server";

type ReconcileEffectRunner = EffectRunner<Effect.Services<ReturnType<typeof reconcileUptimeChecks>>>;

const createScheduleUptimeReconcile = (inngest: PloyzInngest, runEffect: ReconcileEffectRunner) =>
  inngest.createFunction(
    { id: "schedule-uptime-reconcile", retries: 1, triggers: [{ cron: "*/5 * * * *" }], concurrency: [{ limit: 1 }] },
    async ({ step }) => {
      const organizationIds = await step.run("list-organizations", () => runEffect(listCheckedOrganizationIds()));
      if (organizationIds.length > 0) {
        await step.sendEvent("reconcile", organizationIds.map((organizationId) => uptimeReconcileRequested.create({ organizationId })));
      }
      return { organizationCount: organizationIds.length };
    },
  );

/** One Organization per run, so Servers that don't answer hold back only their own. */
const createReconcileUptime = (inngest: PloyzInngest, runEffect: ReconcileEffectRunner) =>
  inngest.createFunction(
    {
      id: "uptime-reconcile",
      retries: 1,
      triggers: [{ event: uptimeReconcileRequested.eventType }],
      concurrency: [{ key: "event.data.organizationId", limit: 1 }, { limit: 10 }],
    },
    async ({ event, step }) => {
      const { organizationId } = requiredEventData(uptimeReconcileRequested)(event);
      return await step.run("reconcile", () => runEffect(reconcileUptimeChecks(organizationId, new Date())));
    },
  );

export const createUptimeReconcileFunctions = (inngest: PloyzInngest, runEffect: ReconcileEffectRunner = runInngestEffect) => [
  createScheduleUptimeReconcile(inngest, runEffect),
  createReconcileUptime(inngest, runEffect),
];
