import type { PloyzInngest, PloyzStepTools } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { branchesToShip, listFollowedOrganizationIds, runDrive } from "./drive.server";
import { branchLane, driveRequested } from "./driver.events";

/** How often a registry rule's tags are read again. */
const FOLLOW_EVERY_MINUTES = 5;

export async function executeDriveDeploy(
  { event, step }: { event: { data: unknown }; step: Pick<PloyzStepTools, "run" | "sleep" | "sendEvent"> },
  runEffect: EffectRunner,
) {
  const asked = requiredEventData(driveRequested)(event);
  // One step: a retry runs the whole drive again. A signed plan that already landed plans nothing; a push builds again.
  const result = await step.run("drive", () => runEffect(runDrive(asked.organizationId, asked.ask)));
  if ("waitSeconds" in result) {
    await step.sleep("wait-for-read-limit", result.waitSeconds * 1000);
    await step.sendEvent("drive-again-in-a-new-run", driveRequested.create({ ...asked, waits: (asked.waits ?? 0) + 1 }));
  }
  const heads = "report" in result ? branchesToShip(result.report) : [];
  if (heads.length > 0) {
    // A run of their own, in each branch's lane, so the commit is read once every push before it is done.
    await step.sendEvent("ship-branch-heads", heads.map((ask) => driveRequested.create({
      organizationId: asked.organizationId, key: `${asked.key}:head:${ask.repositoryId}:${ask.branch}`,
      lane: branchLane(asked.organizationId, ask.repositoryId, ask.branch), ask,
    })));
  }
  return result;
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
