import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { keyRemovalsFor, signKeyRemovalFor } from "#/modules/key-removal/key-removal.server";
import { SignedJson } from "#/modules/volumes/volume-inputs";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const keyRemovalsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: Schema.String })))
  .handler(({ context, data }) => runActor(context, keyRemovalsFor(context.actor, data.organizationSlug)));

export const signKeyRemovalServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    organizationSlug: Schema.String,
    userId: Schema.String,
    steps: Schema.Array(SignedJson).check(Schema.isMaxLength(64)),
  })))
  .handler(({ context, data }) => runActor(context, signKeyRemovalFor(context.actor, data)));
