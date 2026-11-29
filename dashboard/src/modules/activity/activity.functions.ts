import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { readActivity } from "#/modules/activity/activity.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

const ActivityPageInput = Schema.Struct({
  ...OrganizationSlugInput.fields,
  before: Schema.NullOr(Schema.String.check(Schema.isMaxLength(256))),
});

/** One page of the Organization's Activity. Read it through `activity.queries.ts`. */
export const readActivityServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(ActivityPageInput)])
  .handler(({ context, data }) => runActor(context, readActivity(context.caller, {
    namespace: null, service: null, since: null, before: data.before, limit: 50,
  })));
