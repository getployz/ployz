import { Option, Schema } from "effect";
import { attemptLifecycle } from "#/modules/inngest/attempt-lifecycle";
import type { StepTools } from "#/modules/inngest/client";
import { eventData } from "#/modules/inngest/define-event";
import type { EffectRunner } from "#/modules/inngest/run.server";
import { serviceMoveRequested } from "#/modules/service-move/service-move.events";
import {
  bindServiceMoveRun,
  closePendingServiceMove,
  closeStaleServiceMoves,
  executeServiceMoveOnce,
} from "#/modules/service-move/service-move.server";

const CALL_WAIT = "1m";

export async function executeServiceMove(
  { event, step, runId }: { event: { data: unknown }; step: StepTools<"run" | "sleep">; runId: string },
  runEffect: EffectRunner,
) {
  const decoded = eventData(serviceMoveRequested)(event);
  if (Option.isNone(decoded)) return { skipped: "invalid" as const };
  const request = decoded.value;
  const bound = await step.run("bind-run", () => runEffect(bindServiceMoveRun(request, runId)));
  if (bound.kind === "settled") return { attemptId: request.attemptId, state: bound.state };
  for (let tried = 0; ; tried += 1) {
    if (tried > 0) await step.sleep(`wait-for-call-${tried}`, CALL_WAIT);
    const reply = await step.run(
      tried === 0 ? "execute-once" : `execute-once-${tried}`,
      () => runEffect(executeServiceMoveOnce(request, runId)),
    );
    if (reply.state !== "running") return reply;
  }
}

const lifecycle = attemptLifecycle({
  run: {
    id: "move-service",
    triggers: [{ event: serviceMoveRequested.eventType }],
    handler: executeServiceMove,
  },
  cancelId: "cancel-service-move",
  triggeringEvent: Schema.Struct({ data: Schema.Struct({ attemptId: Schema.String }) }),
  closeRun: (runId, end, triggering) =>
    closePendingServiceMove(runId, end, Option.isSome(triggering) ? triggering.value.data.attemptId : undefined),
  sweep: { id: "close-stale-service-moves", closeStale: closeStaleServiceMoves },
});

export const createMoveService = lifecycle.createRun;
export const createCancelServiceMove = lifecycle.createCancel;
export const createServiceMoveFunctions = lifecycle.createFunctions;
