import { Option, Schema } from "effect";
import { attemptLifecycle } from "#/modules/inngest/attempt-lifecycle";
import type { StepTools } from "#/modules/inngest/client";
import { DRAIN_SLOT } from "#/modules/machines/drain-slot";
import { serverDrainRequested } from "#/modules/machines/machines.events";
import { finishDrain, noteDrainStays } from "#/modules/machines/server-drain-volumes.server";
import {
  bindDrainRun,
  cancelDrainRun,
  failDrainRun,
  closeStaleDrains,
  executeDrainOnce,
} from "#/modules/machines/server-drain.server";
import type { EffectRunner } from "#/modules/inngest/run.server";
import { eventData } from "#/modules/inngest/define-event";

/**
 * How long a Drain whose Server doesn't answer waits before it tries again: a Server that answers again is drained
 * within it, and a try spends 2 of a run's 1,000 Inngest steps, so waiting out `DRAIN_PENDING_LIMIT_MS` takes at
 * most about 90.
 */
const SERVER_WAIT = "20s";

/**
 * One Drain: bind the run to its row → claim the row, ask the Engine once and keep its answer on the running row → name
 * why each Service the Engine left for its data stays → end the row with the report. Only `execute-once` touches the
 * Engine, and a retry of it never asks again (see `executeDrainOnce`). While the Cluster doesn't answer, that step
 * leaves the row pending, and the run waits and tries it again, until the request's pending limit ends it.
 */
export async function executeDrainServer(
  { event, step, runId }: { event: { data: unknown }; step: Steps; runId: string },
  runEffect: EffectRunner,
) {
  const decoded = eventData(serverDrainRequested)(event);
  if (Option.isNone(decoded)) return { skipped: "invalid" as const };
  const request = decoded.value;
  const bound = await step.run("bind-run", () => runEffect(bindDrainRun(request, runId)));
  if (bound.kind === "settled") return { attemptId: request.attemptId, state: bound.state };
  for (let tried = 0; ; tried += 1) {
    if (tried > 0) await step.sleep(`wait-for-server-${tried}`, SERVER_WAIT);
    const reply = await step.run(
      tried === 0 ? "execute-once" : `execute-once-${tried}`,
      () => runEffect(executeDrainOnce(request, runId, { waited: tried > 0 })),
    );
    if (reply.state === "pending") continue;
    if (reply.state !== "running") return reply;
    break;
  }
  await step.run("volumes-plan", () => runEffect(noteDrainStays(request, runId)));
  return step.run("finish", () => runEffect(finishDrain(request, runId)));
}

type Steps = StepTools<"run" | "sleep">;

const lifecycle = attemptLifecycle({
  run: {
    id: "drain-server",
    triggers: [{ event: serverDrainRequested.eventType }],
    concurrency: [DRAIN_SLOT],
    handler: executeDrainServer,
  },
  cancelId: "cancel-server-drain",
  triggeringEvent: Schema.Struct({ data: Schema.Struct({ attemptId: Schema.String }) }),
  closeRun: (runId, end, triggering) => {
    const unbound = Option.isSome(triggering) ? triggering.value.data.attemptId : undefined;
    return end === "cancellation" ? cancelDrainRun(runId, unbound) : failDrainRun(runId, unbound);
  },
  sweep: { id: "close-stale-server-drains", closeStale: closeStaleDrains },
});

export const createDrainServer = lifecycle.createRun;
export const createCancelServerDrain = lifecycle.createCancel;
export const createCloseStaleServerDrains = lifecycle.createSweep;
export const createServerDrainFunctions = lifecycle.createFunctions;
