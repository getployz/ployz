import { Effect, Exit, Scope } from "effect";
import { authorizeRequest } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { createRuntimeEventsResponse } from "#/modules/runtime/runtime-events.server";
import type { RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import { AppConfig } from "#/server/config.server";

/** The `FAKE_SERVERS` fixture as a hub that is live and never changes. */
const attachVerifyFixture = (tap: RuntimeTap, fixture: "shop" | "kin") => Effect.promise(() => import("#/modules/runtime/runtime-rows.verify-fixture")).pipe(
  Effect.map(({ verifyRuntimeRows, verifyKinRuntimeRows }) => {
    tap.status({ status: "live" });
    tap.snapshot(fixture === "kin" ? verifyKinRuntimeRows() : verifyRuntimeRows(), new Date().toISOString());
  }),
);

/**
 * The stream of one Organization's runtime hub, for a tab whose session may read it. The tab stays attached until the
 * stream closes, which outlives this Effect, so the attachment keeps this one's services.
 */
export const handleRuntimeEventsRequest = Effect.fn("Runtime.events")(function* (request: Request, organizationSlug: string) {
  const access = yield* authorizeRequest(request.headers, organizationSlug, "project:read");
  const runtime = yield* OrganizationRuntime;
  const { verify: verifyConfig } = yield* AppConfig;
  const verify = import.meta.env.DEV && verifyConfig.runtime;
  const run = Effect.runPromiseWith(yield* Effect.context<never>());
  return createRuntimeEventsResponse({
    request,
    attach: (tap) => run(Effect.gen(function* () {
      const scope = yield* Scope.make();
      yield* (verify ? attachVerifyFixture(tap, verifyConfig.runtimeFixture) : runtime.attach(access.organization.id, tap)).pipe(Scope.provide(scope));
      return () => run(Scope.close(scope, Exit.void));
    })),
  });
});
