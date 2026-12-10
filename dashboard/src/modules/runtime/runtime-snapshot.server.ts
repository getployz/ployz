import "@tanstack/react-start/server-only";
import { Deferred, Effect, Option } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import { clearsRows, type RuntimeHubStatus, type RuntimeSnapshot } from "#/modules/runtime/runtime.collection";
import { AppConfig } from "#/server/config.server";

export const RUNTIME_SNAPSHOT_TIMEOUT_MS = 250;

/**
 * Reads the Organization's current runtime hub snapshot if it is already live or settles within
 * `timeoutMs`. Returns null on timeout so a slow or unreachable Cluster never stalls SSR.
 */
export const readRuntimeSnapshot = Effect.fn("Runtime.snapshot")(function* (
  actor: Actor,
  organizationSlug: string,
  timeoutMs = RUNTIME_SNAPSHOT_TIMEOUT_MS,
) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "project:read");
  const { verify: verifyConfig } = yield* AppConfig;
  if (import.meta.env.DEV && verifyConfig.runtime) {
    const { verifyRuntimeRows, verifyKinRuntimeRows } = yield* Effect.promise(() => import("#/modules/runtime/runtime-rows.verify-fixture"));
    return {
      status: { status: "live" },
      rows: verifyConfig.runtimeFixture === "kin" ? verifyKinRuntimeRows() : verifyRuntimeRows(),
      at: new Date().toISOString(),
    } satisfies RuntimeSnapshot;
  }

  const runtime = yield* OrganizationRuntime;
  const settled = yield* Deferred.make<RuntimeSnapshot>();
  let latestStatus: RuntimeHubStatus = { status: "connecting" };
  const tap: RuntimeTap = {
    status: (status) => {
      latestStatus = status;
      if (clearsRows(status)) {
        Effect.runSync(Deferred.succeed(settled, { status, rows: [], at: null }));
      }
    },
    snapshot: (rows, at) => {
      const status: RuntimeHubStatus = latestStatus.status === "connecting" ? { status: "live" } : latestStatus;
      Effect.runSync(Deferred.succeed(settled, { status, rows, at }));
    },
    rows: () => {},
    close: () => {},
  };

  const result = yield* Effect.scoped(Effect.gen(function* () {
    yield* runtime.attach(organization.id, tap);
    return yield* Deferred.await(settled);
  })).pipe(Effect.timeoutOption(`${timeoutMs} millis`));

  return Option.getOrNull(result);
});
