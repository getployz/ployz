import { createServerFn } from "@tanstack/react-start";
import { Effect } from "effect";
import {
  AskServerRemovalInput,
  EnqueueMachineRemoveInput,
  ForgetServerInput,
  GetMachineRemoveAttemptInput,
  LoadMachineDataLossInput,
} from "#/modules/machines/machine-removal";
import {
  signedRemoval,
  getMachineRemoveAttempt,
  loadMachineDataLoss,
} from "#/modules/machines/machine-removal.server";
import { askRemoval, forgetServerFromDashboard, removeServerFromDashboard } from "#/modules/operations/operations.server";
import {
  authenticated,
  callerMiddleware,
  runActor,
  strictValidator,
} from "#/server/tanstack";

export const loadMachineDataLossServerFn = createServerFn({
  method: "GET",
})
  .middleware(authenticated)
  .validator(strictValidator(LoadMachineDataLossInput))
  .handler(({ context, data }) =>
    runActor(context, Effect.scoped(loadMachineDataLoss(context.actor, data))),
  );

/** Removes a Server: the removal it started. */
export const enqueueMachineRemoveServerFn = createServerFn({
  method: "POST",
})
  .middleware([callerMiddleware(EnqueueMachineRemoveInput)])
  .handler(({ context, data }) =>
    runActor(context, Effect.flatMap(signedRemoval(data.approval), (removal) =>
      removeServerFromDashboard(context.caller, data.machineId, data.confirmDataLoss, data.requestId, removal ?? undefined))),
  );

export const getMachineRemoveAttemptServerFn = createServerFn({
  method: "GET",
})
  .middleware(authenticated)
  .validator(strictValidator(GetMachineRemoveAttemptInput))
  .handler(({ context, data }) =>
    runActor(context, getMachineRemoveAttempt(context.actor, data)),
  );

/** Forgets an offline Server: the removal it started. */
export const forgetServerServerFn = createServerFn({
  method: "POST",
})
  .middleware([callerMiddleware(ForgetServerInput)])
  .handler(({ context, data }) =>
    runActor(context, Effect.flatMap(signedRemoval(data.approval), (removal) =>
      forgetServerFromDashboard(context.caller, data.machineId, data.requestId, removal ?? undefined))),
  );

export const askServerRemovalServerFn = createServerFn({
  method: "POST",
})
  .middleware([callerMiddleware(AskServerRemovalInput)])
  .handler(({ context, data }) =>
    runActor(context, askRemoval(context.caller, data.machineId, data.confirmDataLoss)),
  );
