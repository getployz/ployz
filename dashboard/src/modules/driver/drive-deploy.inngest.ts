import type { PloyzInngest, PloyzStepTools } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { listFollowedOrganizationIds, runDrive } from "./drive.server";
import { driveRequested } from "./driver.events";

/** How often a registry rule's tags are read again. */
const FOLLOW_EVERY_MINUTES = 5;

export async function executeDriveDeploy(
  { event, step }: { event: { data: unknown }; step: Pick<PloyzStepTools, "run"> },
  runEffect: EffectRunner,
) {
  const { organizationId, ask } = requiredEventData(driveRequested)(event);
  // One step: a retry runs the whole drive again. A signed plan that already landed plans nothing; a push builds again.
  return step.run("drive", () => runEffect(runDrive(organizationId, ask)));
}

/**
 * The one job that deploys for Cloud. It holds no state of its own: it opens the Organization's Servers and runs one
 * drive under their Deploy leases.
 */
export const createDriveDeploy = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    {
      id: "drive-deploy",
      retries: 2,
      triggers: [{ event: driveRequested.eventType }],
      concurrency: [{ key: "event.data.organizationId", limit: 4 }, { key: "event.data.lane", limit: 1 }],
      timeouts: { finish: "2h" },
    },
    async ({ event, step }) => executeDriveDeploy({ event, step }, runEffect),
  );

export async function executeScheduleRegistryFollow(
  { step, now }: { step: Pick<PloyzStepTools, "run" | "sendEvent">; now: Date },
  runEffect: EffectRunner,
) {
  const organizationIds = await step.run("list-organizations", () => runEffect(listFollowedOrganizationIds()));
  const slot = Math.floor(now.getTime() / (FOLLOW_EVERY_MINUTES * 60_000));
  if (organizationIds.length > 0) {
    await step.sendEvent("follow-tags", organizationIds.map((organizationId) =>
      driveRequested.create({ organizationId, key: `follow:${slot}`, lane: `${organizationId}:follow`, ask: { kind: "follow" } })));
  }
  return { organizationCount: organizationIds.length };
}

/** Read every registry rule's tags again. */
export const createScheduleRegistryFollow = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    {
      id: "schedule-registry-follow",
      retries: 1,
      triggers: [{ cron: `TZ=UTC */${FOLLOW_EVERY_MINUTES} * * * *` }],
      concurrency: [{ limit: 1 }],
    },
    async ({ step }) => executeScheduleRegistryFollow({ step, now: new Date() }, runEffect),
  );
