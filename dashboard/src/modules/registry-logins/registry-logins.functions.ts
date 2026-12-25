import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";
import { readRegistryLogins, removeRegistryLogin, requireLoginEditor } from "./registry-logins.server";

export const readRegistryLoginsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, readRegistryLogins(context.actor, data)));

/** Whether this person may save a login now. The login itself never comes here. */
export const maySaveLoginServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.as(requireLoginEditor(context.actor, data), true)));

export const removeRegistryLoginServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ ...OrganizationSlugInput.fields, host: Schema.NonEmptyString.check(Schema.isMaxLength(300)) })))
  .handler(({ context, data }) => runActor(context, removeRegistryLogin(context.actor, data)));
