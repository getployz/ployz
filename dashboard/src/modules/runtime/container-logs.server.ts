import "@tanstack/react-start/server-only";
import { Effect, Exit, Schema, Scope } from "effect";
import { authorizeRequest } from "#/modules/organization/access.server";
import { organizationSlugSchema } from "#/modules/organization/tables";
import { findEnvironment } from "#/modules/places/places";
import { Validation } from "#/server/public-error";
import { backfillThenFollow } from "./container-log-events.server";
import { OrganizationRuntime } from "./organization-runtime.server";
import { SealedNames } from "./ployz.server";

/** An unknown key is refused, so a selection this can't narrow by never answers with more than was asked for. */
export const logSearchSchema = Schema.Struct({
  organizationSlug: organizationSlugSchema,
  projectSlug: Schema.String,
  environmentSlug: Schema.String,
}).annotate({ parseOptions: { onExcessProperty: "error" } });
export type LogSearch = typeof logSearchSchema.Type;

/** The Namespace of the Environment a request names. Only an Environment has one here, so no request names Ployz's own. */
export const logNamespace = Effect.fn("Runtime.logNamespace")(function* ({ projectSlug, environmentSlug }: Pick<LogSearch, "projectSlug" | "environmentSlug">) {
  const place = findEnvironment([], { project: projectSlug, environment: environmentSlug });
  if (!place.ok) return yield* new Validation({ message: place.refusal.message });
  return place.found.namespace;
});

/** Whether the request's session may read the Organization's container logs now, and whether they're shown to it. */
export const authorizeLogs = Effect.fn("Runtime.authorizeLogs")(function* (request: Request, organizationSlug: string) {
  const access = yield* authorizeRequest(request.headers, organizationSlug, "logs:read");
  return { organizationId: access.organization.id, shown: access.kind !== "support" || access.shows.logs };
});

/**
 * A Server masks every Sealed value before a line leaves it, and withholds those values from Cloud's key. So Cloud has
 * no names to mask by, and answers each reader that asks with none.
 */
const maskedByServer = Effect.gen(function* () {
  const names = new SealedNames();
  let open = true;
  yield* Effect.addFinalizer(() => Effect.sync(() => { open = false; names.close(); }));
  yield* Effect.forkScoped(Effect.promise(async () => {
    while (open) {
      names.begin().done([]);
      await names.wanted();
    }
  }));
  return names;
});

/** An Environment's live lines, read from its Servers. The response owns the scope until its reader disconnects. */
export const openContainerLogs = Effect.fn("Runtime.openContainerLogs")(function* (request: Request, search: LogSearch) {
  const { organizationId, shown } = yield* authorizeLogs(request, search.organizationSlug);
  if (!shown) return { type: "hidden" as const };
  const namespace = yield* logNamespace(search);
  const scope = yield* Scope.make();
  const close = Scope.close(scope, Exit.void);
  return yield* Effect.gen(function* () {
    const session = yield* (yield* OrganizationRuntime).open(organizationId);
    if (session.status !== "connected") {
      yield* close;
      return { type: "offline" as const };
    }
    const options = { filter: { namespace }, sealed: yield* maskedByServer, tail: 200, signal: request.signal };
    const tail = yield* session.connected.logs({ ...options, follow: false });
    const follow = yield* session.connected.logs({ ...options, follow: true });
    return { type: "stream" as const, events: backfillThenFollow(tail, follow), close };
  }).pipe(Effect.provideService(Scope.Scope, scope), Effect.onError(() => close));
});
