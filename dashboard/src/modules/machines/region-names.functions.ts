import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { listRegionNames, setRegionName } from "#/modules/machines/region-names.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

export const listRegionNamesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, listRegionNames(context.actor, data)));

export const setRegionNameServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    ...OrganizationSlugInput.fields, key: Schema.String.check(Schema.isMaxLength(63)), name: Schema.String.check(Schema.isMaxLength(80)),
  })))
  .handler(({ context, data }) => runActor(context, setRegionName(context.actor, data)));
