import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { serverRemovals, setServerRemovals } from "#/modules/policy/asks.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

export const serverRemovalsServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(OrganizationSlugInput)])
  .handler(({ context }) => runActor(context, serverRemovals(context.caller.organization.id)));

export const setServerRemovalsServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({ organizationSlug: Schema.NonEmptyString, serverRemovals: Schema.Literals(["ask", "allow"]) }))])
  .handler(({ context, data }) => runActor(context, setServerRemovals(context.caller, data.serverRemovals)));
