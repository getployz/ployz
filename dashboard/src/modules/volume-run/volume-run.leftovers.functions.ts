import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { listServerLeftovers, trashOrphanRoot } from "#/modules/volume-run/volume-run.leftovers.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const listServerLeftoversServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, machineId: rustMachineIdSchema })))
  .handler(({ context, data }) => runActor(context, listServerLeftovers(context.actor, data)));

export const trashOrphanRootServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...OrganizationSlugInput.fields,
    machineId: rustMachineIdSchema,
    dockerVolume: Schema.NonEmptyString,
  })))
  .handler(({ context, data }) => runActor(context, trashOrphanRoot(context.actor, data)));
