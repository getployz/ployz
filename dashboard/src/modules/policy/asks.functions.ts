import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { organizationAsksOf, setOrganizationAsks } from "#/modules/policy/asks.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

const AskOrAllow = Schema.optionalKey(Schema.Literals(["ask", "allow"]));

export const organizationAsksServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(OrganizationSlugInput)])
  .handler(({ context }) => runActor(context, organizationAsksOf(context.caller.organization.id)));

export const setOrganizationAsksServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({
    organizationSlug: Schema.NonEmptyString,
    serverRemovals: AskOrAllow,
    agentDeploys: AskOrAllow,
    destructiveDeploys: AskOrAllow,
  }))])
  .handler(({ context, data: { organizationSlug: _, ...change } }) => runActor(context, setOrganizationAsks(context.caller, change)));
