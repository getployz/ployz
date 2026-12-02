import { Option, Schema } from "effect";
import { attemptLifecycle } from "#/modules/inngest/attempt-lifecycle";
import type { StepTools } from "#/modules/inngest/client";
import { eventData } from "#/modules/inngest/define-event";
import type { EffectRunner } from "#/modules/inngest/run.server";
import { serviceMoveRequested } from "#/modules/service-move/service-move.events";
import {
  bindServiceMoveRun,
  closeServiceMoveRun,
  closeStaleServiceMoves,
  executeServiceMoveOnce,
} from "#/modules/service-move/service-move.server";

/** One move: bind the run to its row, then claim it and ask the Engine once. */
export async function executeServiceMove(
  { event, step, runId }: { event: { data: unknown }; step: StepTools<"run">; runId: string },
  runEffect: EffectRunner,
) {
  const decoded = eventData(serviceMoveRequested)(event);
  if (Option.isNone(decoded)) return { skipped: "invalid" as const };
  const request = decoded.value;
  const bound = await step.run("bind-run", () => runEffect(bindServiceMoveRun(request, runId)));
  if (bound.kind === "settled") return { attemptId: request.attemptId, state: bound.state };
  return step.run("execute-once", () => runEffect(executeServiceMoveOnce(request, runId)));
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
    closeServiceMoveRun(runId, end, Option.isSome(triggering) ? triggering.value.data.attemptId : undefined),
  sweep: { id: "close-stale-service-moves", closeStale: closeStaleServiceMoves },
});

export const createMoveService = lifecycle.createRun;
export const createCancelServiceMove = lifecycle.createCancel;
export const createServiceMoveFunctions = lifecycle.createFunctions;
