import type { MachineId, MachineUpgradeAttemptId } from "@ployz/sdk";
import { and, eq, inArray } from "drizzle-orm";
import { Effect, Option } from "effect";
import { attemptLifecycle } from "#/modules/inngest/attempt-lifecycle";
import type { StepTools } from "#/modules/inngest/client";
import { sealingKeyEnsureRequested } from "#/modules/sealing/sealing.events";
import { serverUpgradeRequested } from "#/modules/server-upgrade/server-upgrade.events";
import { upgradeFailedMail } from "#/modules/server-upgrade/upgrade-failed-mail";
import { queueOrganizationMail } from "#/modules/notifications/recipients.server";
import { machineUpgradeAttemptId } from "#/modules/runtime/ployz.server";
import { type FinalOutcome, type ReleaseChannel, type SkipReason } from "#/modules/server-upgrade/server-upgrade";
import { serverUpgradeAttempt } from "#/modules/server-upgrade/tables";
import {
  claimQueuedAttempts,
  closeRunUpgradeAttempts,
  closeStaleUpgradeAttempts,
  finalOutcome,
  finishUpgradeAttempt,
  listAutomaticUpgradeOrganizationIds,
  listUnknownRollouts,
  observeUpgradeableServer,
  organizationReleaseChannel,
  pollUpgradeOnServer,
  observeServerNames,
  queueServersBehind,
  skipUpgradeAttempt,
  stopQueuedAttempts,
  readUpgradeFailures,
  type RolloutAttempts,
  recordUpgradeAttempt,
  requestUpgradeOnServer,
} from "#/modules/server-upgrade/server-upgrade.server";
import { AppConfig } from "#/server/config.server";
import type { EffectRunner } from "#/modules/inngest/run.server";
import { eventData } from "#/modules/inngest/define-event";

const POLL_INTERVAL_MS = 15_000;
const SWEEP_INTERVAL_MS = 60 * 60_000;

type Request = Omit<typeof serverUpgradeRequested.schema.Type, "machineId"> & { readonly channel: ReleaseChannel };
/** One Server's part of a Rollout: skipped before anything started on it, or attempted to an outcome. */
type ServerResult =
  | { readonly kind: "skipped"; readonly reason: SkipReason }
  | { readonly kind: "attempted"; readonly attemptId: string; readonly name: string; readonly outcome: FinalOutcome };

/**
 * One Rollout run along the Organization's Release Channel: the named Server, or every Server behind (online, idle,
 * older than the newest release on the channel for its line) in name order, one at a time; an automatic one skips a
 * Halted release. Its Servers show as queued from the start. It stops at the first outcome that isn't `succeeded`,
 * and the rest never start; a Server that went offline, can't be reached or refuses as Busy ends `skipped` and the
 * Rollout goes on. One that didn't finish mails the members.
 */
export async function executeRollOutServerUpgrade(
  { event, step, runId }: { event: { data: unknown }; step: StepTools<"run" | "sendEvent" | "sleep">; runId: string },
  runEffect: EffectRunner,
) {
  const decoded = eventData(serverUpgradeRequested)(event);
  if (Option.isNone(decoded)) return { skipped: "invalid" as const };
  const request = decoded.value;
  const { machineId, attempts, ...rest } = request;
  const channel = await step.run("read-channel", () => runEffect(organizationReleaseChannel(request.organizationId)));
  let legs: ReadonlyArray<{ readonly machineId: MachineId; readonly attemptId?: MachineUpgradeAttemptId }>;
  if (machineId !== null) {
    legs = [{ machineId, attemptId: request.attemptId }];
  } else if (attempts !== undefined) {
    await step.run("claim-queued", () => runEffect(claimQueuedAttempts(request.organizationId, attempts.map(({ attemptId }) => attemptId), runId)));
    legs = attempts;
  } else {
    legs = await step.run("queue-servers", () => runEffect(queueServersBehind({ ...rest, organizationId: request.organizationId }, channel, runId)));
  }

  const results = [];
  for (const leg of legs) {
    const result = await upgradeServer({ request: { ...rest, attemptId: leg.attemptId, channel }, machineId: leg.machineId, step, runId }, runEffect);
    results.push({ machineId: leg.machineId, ...result });
    if (result.kind === "attempted" && result.outcome !== "succeeded") {
      const rest = legs.flatMap(({ attemptId }) => attemptId === undefined ? [] : [attemptId]);
      await step.run("stop-queued", () => runEffect(stopQueuedAttempts(and(
        eq(serverUpgradeAttempt.organizationId, request.organizationId),
        inArray(serverUpgradeAttempt.attemptId, rest),
      ))));
      break;
    }
  }
  const failed = results.flatMap((result) =>
    result.kind === "attempted" && result.outcome !== "succeeded" ? [result] : []);
  if (failed.length > 0) {
    await step.run("mail-upgrade-failures", () => runEffect(mailUpgradeFailures(
      runId,
      { organizationId: request.organizationId, attemptIds: failed.map(({ attemptId }) => attemptId) },
      new Map(failed.flatMap(({ machineId, name }) => name === undefined ? [] : [[machineId, name]])),
    )));
  }
  await step.sendEvent("ensure-cluster-sealing-key",
    sealingKeyEnsureRequested.create({ organizationId: request.organizationId }));
  return { results };
}

/**
 * Queue one email per member naming the Rollout's failed attempts, keyed on its run so the handler and the lifecycle
 * close send it once; how many members it queued for. A Server `names` lacks is named from the Runtime Watch.
 */
const mailUpgradeFailures = Effect.fn("ServerUpgrade.mailFailures")(function* (
  runId: string,
  rollout: RolloutAttempts,
  names: ReadonlyMap<string, string>,
) {
  const read = yield* readUpgradeFailures(rollout);
  if (read === null) return 0;
  const { organizationId, organization, failures } = read;
  const watched = failures.every(({ machineId }) => names.has(machineId)) ? names : yield* observeServerNames(organizationId);
  const [first, ...rest] = failures.map((failure) => ({
    ...failure,
    name: names.get(failure.machineId) ?? watched.get(failure.machineId) ?? failure.machineId.slice(0, 12),
  }));
  if (first === undefined) return 0;
  const config = yield* AppConfig;
  return yield* queueOrganizationMail({
    organizationId,
    type: "upgrade-failed",
    key: `upgrade-rollout:${runId}`,
    content: upgradeFailedMail({ organization, failures: [first, ...rest], origin: config.app.url.origin }),
  });
});

/** Close the run's running attempts as `unknown`, then mail its failures as the handler would have. */
const closeRollout = Effect.fn("ServerUpgrade.closeRollout")(function* (runId: string) {
  const closed = yield* closeRunUpgradeAttempts(runId);
  yield* mailUpgradeFailures(runId, { inngestRunId: runId }, new Map());
  return closed;
});

/**
 * Close attempts whose run was lost, then mail every Rollout that ended `unknown` within two sweeps. A retry
 * after a failed send finds nothing left to close but the same Rollouts to mail; their keys send each once.
 */
const closeStaleRollouts = Effect.fn("ServerUpgrade.closeStaleRollouts")(function* () {
  const closed = yield* closeStaleUpgradeAttempts();
  const runIds = yield* listUnknownRollouts(2 * SWEEP_INTERVAL_MS);
  yield* Effect.forEach(runIds, (runId) => mailUpgradeFailures(runId, { inngestRunId: runId }, new Map()), { discard: true });
  return { closed };
});

/**
 * Upgrade one Server: observe it online and idle → record the attempt → request the Upgrade along the channel → poll
 * until the outcome is terminal → record it. Twenty minutes from the attempt's `startedAt` without one records
 * `unknown` with the last stage seen.
 */
async function upgradeServer(
  { request, machineId, step, runId }: { request: Request; machineId: MachineId; step: StepTools<"run" | "sendEvent" | "sleep">; runId: string },
  runEffect: EffectRunner,
): Promise<ServerResult> {
  const { organizationId, channel, attemptId: requested, ...event } = request;
  const observed = await step.run(`observe-server-${machineId}`, async () => {
    const server = await runEffect(observeUpgradeableServer(organizationId, machineId).pipe(Effect.option));
    if (Option.isNone(server) || server.value === null) {
      const reason = Option.isNone(server) ? "unreachable" as const : "offline" as const;
      if (requested !== undefined) await runEffect(skipUpgradeAttempt(organizationId, requested, reason));
      return { skipped: reason };
    }
    // Minted here so every retry of a later step reuses it.
    return { name: server.value.name, fromVersion: server.value.version, attemptId: requested ?? machineUpgradeAttemptId(crypto.randomUUID()) };
  });
  if ("skipped" in observed) return { kind: "skipped", reason: observed.skipped };
  const { name, fromVersion, attemptId } = observed;
  await step.run(`record-attempt-${machineId}`, () => runEffect(recordUpgradeAttempt({
    request: { organizationId, ...event, machineId },
    attemptId,
    channel,
    fromVersion,
    inngestRunId: runId,
    serverName: name,
  })));
  const attempt = await step.run(`request-upgrade-${machineId}`, () =>
    runEffect(requestUpgradeOnServer({ organizationId, machineId, attemptId, channel })));
  if (attempt === null) return { kind: "skipped", reason: "busy" };

  let outcome = "refused" in attempt
    ? { outcome: "failed" as const, stage: null, error: attempt.refused }
    : finalOutcome(attempt);
  poll: for (let poll = 0; outcome === null; poll += 1) {
    await step.sleep(`wait-${machineId}-${poll}`, POLL_INTERVAL_MS);
    const polled = await step.run(`poll-upgrade-${machineId}-${poll}`, () =>
      runEffect(pollUpgradeOnServer({ organizationId, machineId, attemptId, channel })));
    switch (polled.kind) {
      case "expired":
        break poll;
      case "unreadable":
        continue;
      case "read":
        outcome = finalOutcome(polled.attempt);
    }
  }
  const recorded = outcome ?? { outcome: "unknown" as const, stage: null, error: null };
  await step.run(`record-outcome-${machineId}`, () => runEffect(finishUpgradeAttempt({ organizationId, attemptId, ...recorded })));
  return { kind: "attempted", attemptId, name, outcome: recorded.outcome };
}

const lifecycle = attemptLifecycle({
  run: {
    id: "roll-out-server-upgrade",
    triggers: [{ event: serverUpgradeRequested.eventType }],
    concurrency: [{ key: "event.data.organizationId", limit: 1 }],
    handler: executeRollOutServerUpgrade,
  },
  cancelId: "cancel-server-upgrade",
  closeRun: closeRollout,
  sweep: {
    id: "schedule-server-upgrades",
    closeStale: closeStaleRollouts,
    afterSweep: async (step, runEffect) => {
      const organizationIds = await step.run("list-automatic-organizations", () => runEffect(listAutomaticUpgradeOrganizationIds()));
      if (organizationIds.length > 0) {
        await step.sendEvent("request-automatic-rollouts", organizationIds.map((organizationId) =>
          serverUpgradeRequested.create({ organizationId, machineId: null, trigger: "automatic", userId: null })));
      }
      return { organizationCount: organizationIds.length };
    },
  },
});

export const createRollOutServerUpgrade = lifecycle.createRun;
export const createCancelServerUpgrade = lifecycle.createCancel;
export const createScheduleServerUpgrades = lifecycle.createSweep;
export const createServerUpgradeFunctions = lifecycle.createFunctions;
