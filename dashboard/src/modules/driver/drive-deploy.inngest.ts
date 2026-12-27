import { Effect, Option, Schema } from "effect";
import { NonRetriableError } from "inngest";
import type { PloyzInngest, PloyzStepTools } from "#/modules/inngest/client";
import { requiredEventData } from "#/modules/inngest/define-event";
import { attemptRunLifecycle } from "#/modules/inngest/attempt-lifecycle";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { closeLostDrive } from "./branch-ship.server";
import { allLanded, closeLostPlan, dropBuilds, heldBranches, listFollowedOrganizationIds, readReplaced, runDrive, shipOvertaken } from "./drive.server";
import { type BranchToShip, branchLane, type DriveAsk, DRIVE_LIMIT_HOURS, driveRequested, headKey, planKey } from "./driver.events";

/** How often a registry rule's tags are read again. */
const FOLLOW_EVERY_MINUTES = 5;

type DriveStep = Pick<PloyzStepTools, "run" | "sleep" | "sendEvent">;
type Asked = ReturnType<typeof driveRequested.create>["data"];

const STOPPED = "The rest of the deploy stopped first, so it wasn't built.";

/** Ship each branch's newest commit in the branch's own lane, so it reads the head once earlier pushes are done. */
async function shipHeads(step: DriveStep, asked: Asked, branches: readonly BranchToShip[]) {
  if (branches.length === 0) return;
  await step.sendEvent("ship-heads-after-queued-pushes", branches.map(({ repositoryId, branch }) => driveRequested.create({
    organizationId: asked.organizationId, key: headKey(asked.key, { repositoryId, branch }),
    lane: branchLane(asked.organizationId, repositoryId, branch), ask: { kind: "head", repositoryId, branch },
  })));
}

const sameBranch = (left: BranchToShip, right: BranchToShip) => left.repositoryId === right.repositoryId && left.branch === right.branch;

/**
 * Hand out signed rules, then queue the plan signed beside them as an ordinary `signed` drive, which an older worker can
 * take over. The plan carries its own signatures and needs no rule, so it is queued also when the hand-out failed or
 * missed Servers.
 */
async function handOutRules(step: DriveStep, asked: Asked, ask: Extract<DriveAsk, { kind: "signed_rules" }>, runEffect: EffectRunner) {
  const handingOut = step.run("hand-out-rules", () => runEffect(runDrive(asked.organizationId, ask, asked.key)));
  const [handedOut] = await Promise.allSettled([handingOut]);
  const report = handedOut.status === "fulfilled" && "report" in handedOut.value ? handedOut.value.report : null;
  const held = report === null ? [] : heldBranches(report);
  const isHeld = (build: BranchToShip) => held.some((branch) => sameBranch(branch, build));
  const ships = ask.builds?.filter(isHeld) ?? held;
  const after = ask.plan === undefined ? asked.key : planKey(asked.key);
  if (ask.plan === undefined) await shipHeads(step, asked, ships);
  else {
    const others = held.filter((branch) => !ships.some((ship) => sameBranch(ship, branch)));
    let plan: Extract<DriveAsk, { kind: "signed" }> = { kind: "signed", ...ask.plan };
    if (ships.length > 0) plan = { ...plan, ships };
    if (others.length > 0) plan = { ...plan, overtakes: others };
    await step.sendEvent("queue-plan", driveRequested.create({ ...asked, key: after, ask: plan }));
  }
  const refused = report === null ? [] : ask.builds?.filter((build) => !isHeld(build)) ?? [];
  if (refused.length > 0) {
    const why = report?.rules.flatMap(({ missed }) => missed)[0]?.message ?? "None of them answered.";
    await step.run("end-builds-no-server-took", () => runEffect(dropBuilds(asked.organizationId, after, refused, `No server took deploy on push. ${why}`)));
  }
  if (handedOut.status === "fulfilled") return handedOut.value;
  const cause: unknown = handedOut.reason;
  throw new NonRetriableError(cause instanceof Error ? cause.message : "The rules weren't handed out.", { cause });
}

export async function executeDriveDeploy({ event, step }: { event: { data: unknown }; step: DriveStep }, runEffect: EffectRunner) {
  const asked = requiredEventData(driveRequested)(event);
  const { ask } = asked;
  if (ask.kind === "signed_rules") return handOutRules(step, asked, ask, runEffect);
  // A step of its own, so a retry of the drive still knows what the Servers ran before it began.
  const replaced = ask.kind === "signed" && ask.overtakes !== undefined
    ? await step.run("read-what-the-plan-replaces", () => runEffect(readReplaced(asked.organizationId, ask))) : null;
  // One step: a retry runs the whole drive again. A signed plan that already landed plans nothing; a push builds again.
  const result = await step.run("drive", () => runEffect(runDrive(asked.organizationId, ask, asked.key)));
  if ("waitSeconds" in result) {
    await step.sleep("wait-for-read-limit", result.waitSeconds * 1000);
    await step.sendEvent("drive-again-in-a-new-run", driveRequested.create({ ...asked, waits: (asked.waits ?? 0) + 1 }));
  }
  if (ask.kind === "signed" && "report" in result) {
    const { ships = [], overtakes } = ask;
    if (allLanded(result.report)) await shipHeads(step, asked, ships);
    else if (ships.length > 0) {
      await step.run("end-builds-after-a-stopped-deploy", () => runEffect(dropBuilds(asked.organizationId, asked.key, ships, STOPPED)));
    }
    if (overtakes !== undefined && replaced !== null) {
      await step.run("ship-pushes-the-plan-overtook", () => runEffect(shipOvertaken(asked.organizationId, ask, overtakes, replaced)));
    }
  }
  return result;
}

/**
 * The one job that deploys for Cloud: it opens the Organization's Servers and runs one drive under their Deploy leases.
 * It needs no state to do so; a branch's row only says how its last drive went, and a run that is lost closes it.
 */
export const { createRun: createDriveDeploy, createCancel: createCancelDriveDeploy } = attemptRunLifecycle({
  run: {
    id: "drive-deploy",
    retries: 2,
    triggers: [{ event: driveRequested.eventType }],
    concurrency: [{ key: "event.data.organizationId", limit: 4 }, { key: "event.data.lane", limit: 1 }],
    timeouts: { finish: `${DRIVE_LIMIT_HOURS}h` },
    handler: ({ event, step }, runEffect) => executeDriveDeploy({ event, step }, runEffect),
  },
  cancelId: "cancel-drive-deploy",
  triggeringEvent: Schema.Struct({ data: driveRequested.schema }),
  triggeringOnFailure: true,
  closeRun: (_runId, end, triggering) => Option.match(triggering, {
    onNone: () => Effect.succeed(0),
    onSome: ({ data }) => data.ask.kind === "signed" || data.ask.kind === "signed_rules"
      ? closeLostPlan(data.organizationId, data.key, data.ask) : closeLostDrive(data.organizationId, data.key, data.ask, end),
  }),
});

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
