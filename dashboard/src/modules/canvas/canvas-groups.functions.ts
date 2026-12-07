import { createServerFn } from "@tanstack/react-start";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";
import {
  assignCanvasNodesToGroupSchema,
  createCanvasGroupSchema,
  removeCanvasGroupSchema,
  updateCanvasGroupSchema,
} from "./canvas-groups";
import {
  assignCanvasNodesToGroup,
  createCanvasGroup,
  removeCanvasGroup,
  updateCanvasGroup,
} from "./canvas-groups.server";

export const createCanvasGroupServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(createCanvasGroupSchema))
  .handler(({ context, data }) => runActor(context, createCanvasGroup(context.actor, data)));

export const updateCanvasGroupServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(updateCanvasGroupSchema))
  .handler(({ context, data }) => runActor(context, updateCanvasGroup(context.actor, data)));

export const removeCanvasGroupServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(removeCanvasGroupSchema))
  .handler(({ context, data }) => runActor(context, removeCanvasGroup(context.actor, data)));

export const assignCanvasNodesToGroupServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(assignCanvasNodesToGroupSchema))
  .handler(({ context, data }) => runActor(context, assignCanvasNodesToGroup(context.actor, data)));
