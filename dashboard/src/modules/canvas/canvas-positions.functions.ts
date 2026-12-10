import { createServerFn } from "@tanstack/react-start";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";
import { placeCanvasNodesSchema, updateCanvasPositionSchema, updateCanvasPositionsBatchSchema } from "./canvas-positions";
import { placeCanvasNodes, updateCanvasPosition, updateCanvasPositionsBatch } from "./canvas-positions.server";

export const updateCanvasPositionServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(updateCanvasPositionSchema))
  .handler(({ context, data }) => runActor(context, updateCanvasPosition(context.actor, data)));

export const updateCanvasPositionsBatchServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(updateCanvasPositionsBatchSchema))
  .handler(({ context, data }) => runActor(context, updateCanvasPositionsBatch(context.actor, data)));

export const placeCanvasNodesServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(placeCanvasNodesSchema))
  .handler(({ context, data }) => runActor(context, placeCanvasNodes(context.actor, data)));
