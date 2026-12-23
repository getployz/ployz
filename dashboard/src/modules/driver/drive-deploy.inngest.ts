import { NonRetriableError } from "inngest";
import type { PloyzInngest, PloyzStepTools } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { allLanded, type BranchToShip, heldBranches, listFollowedOrganizationIds, runDrive } from "./drive.server";
import { branchLane, type DriveAsk, driveRequested } from "./driver.events";

/** How often a registry rule's tags are read again. */
const FOLLOW_EVERY_MINUTES = 5;

type DriveStep = Pick<PloyzStepTools, "run" | "sleep" | "sendEvent">;
type Asked = ReturnType<typeof driveRequested.create>["data"];

/** Ship each branch's newest commit in the branch's own lane, so it reads the head once earlier pushes are done. */
async function shipHeads(step: DriveStep, asked: Asked, branches: readonly BranchToShip[]) {
  if (branches.length === 0) return;
  await step.sendEvent("ship-heads-after-queued-pushes", branches.map(({ repositoryId, branch }) => driveRequested.create({
    organizationId: asked.organizationId, key: `${asked.key}:head:${repositoryId}:${branch}`,
    lane: branchLane(asked.organizationId, repositoryId, branch), ask: { kind: "head", repositoryId, branch },
  })));
}

/**
 * Hand out signed rules, then queue the plan signed beside them as an ordinary `signed` drive, which an older worker can
 * take over. The plan carries its own signatures and needs no rule, so it is queued also when the hand-out failed or
 * missed Servers.
 */
async function handOutRules(step: DriveStep, asked: Asked, ask: Extract<DriveAsk, { kind: "signed_rules" }>, runEffect: EffectRunner) {
  const handingOut = step.run("hand-out-rules", () => runEffect(runDrive(asked.organizationId, ask)));
  const [handedOut] = await Promise.allSettled([handingOut]);
  const ships = handedOut.status === "fulfilled" && "report" in handedOut.value ? heldBranches(handedOut.value.report) : [];
  if (ask.plan === undefined) await shipHeads(step, asked, ships);
  else {
    const plan = { kind: "signed", ...ask.plan } as const;
    await step.sendEvent("queue-plan", driveRequested.create({
      ...asked, key: `${asked.key}:plan`, ask: ships.length === 0 ? plan : { ...plan, ships },
    }));
  }
  if (handedOut.status === "fulfilled") return handedOut.value;
  const cause: unknown = handedOut.reason;
  throw new NonRetriableError(cause instanceof Error ? cause.message : "The rules weren't handed out.", { cause });
}

export async function executeDriveDeploy({ event, step }: { event: { data: unknown }; step: DriveStep }, runEffect: EffectRunner) {
  const asked = requiredEventData(driveRequested)(event);
  if (asked.ask.kind === "signed_rules") return handOutRules(step, asked, asked.ask, runEffect);
  // One step: a retry runs the whole drive again. A signed plan that already landed plans nothing; a push builds again.
  const result = await step.run("drive", () => runEffect(runDrive(asked.organizationId, asked.ask)));
  if ("waitSeconds" in result) {
    await step.sleep("wait-for-read-limit", result.waitSeconds * 1000);
    await step.sendEvent("drive-again-in-a-new-run", driveRequested.create({ ...asked, waits: (asked.waits ?? 0) + 1 }));
  }
  if (asked.ask.kind === "signed" && "report" in result && allLanded(result.report)) await shipHeads(step, asked, asked.ask.ships ?? []);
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
