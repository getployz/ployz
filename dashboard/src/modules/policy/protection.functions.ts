import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { protect, protections, unprotect } from "#/modules/policy/protection.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

export const protectedEnvironmentsServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(OrganizationSlugInput)])
  .handler(({ context }) => runActor(context, Effect.map(protections(context.caller.organization.id), (protecting) => [...protecting.keys()])));

export const setProtectedServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({ organizationSlug: Schema.NonEmptyString, environmentId: Schema.NonEmptyString, protected: Schema.Boolean }))])
  .handler(({ context, data }) => runActor(context, data.protected
    ? Effect.as(protect(context.caller, data.environmentId), null)
    : Effect.as(unprotect(context.caller, data.environmentId), null)));
