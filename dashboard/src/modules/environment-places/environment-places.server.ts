import "@tanstack/react-start/server-only";
import { and, eq, inArray } from "drizzle-orm";
import { Effect } from "effect";
import { refused } from "#/lib/refusal";
import { Database } from "#/server/database.server";
import { environmentPlace } from "./tables";

/** The Project and Environment names of `environmentId` in `organizationId`, or null when Cloud never knew it. */
export const placeOfEnvironment = Effect.fn("EnvironmentPlaces.ofEnvironment")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [place] = yield* drizzle.select({ project: environmentPlace.project, environment: environmentPlace.environment })
    .from(environmentPlace)
    .where(and(eq(environmentPlace.organizationId, organizationId), eq(environmentPlace.environmentId, environmentId)));
  return place ?? null;
});

/** The Environment that runs in `namespace` in `organizationId`, or null when Cloud never knew it. */
export const placeOfNamespace = Effect.fn("EnvironmentPlaces.ofNamespace")(function* (organizationId: string, namespace: string) {
  const { drizzle } = yield* Database;
  const [place] = yield* drizzle.select({ environmentId: environmentPlace.environmentId, project: environmentPlace.project, environment: environmentPlace.environment })
    .from(environmentPlace)
    .where(and(eq(environmentPlace.organizationId, organizationId), eq(environmentPlace.namespace, namespace)));
  return place ?? null;
});

/** The Namespace each of `environmentIds` runs in, for those Cloud knows. */
export const namespacesOf = Effect.fn("EnvironmentPlaces.namespaces")(function* (organizationId: string, environmentIds: ReadonlyArray<string>) {
  if (environmentIds.length === 0) return new Map<string, string>();
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ environmentId: environmentPlace.environmentId, namespace: environmentPlace.namespace })
    .from(environmentPlace)
    .where(and(eq(environmentPlace.organizationId, organizationId), inArray(environmentPlace.environmentId, [...environmentIds])));
  return new Map(rows.map((row) => [row.environmentId, row.namespace]));
});

export type EnvironmentScope = { readonly project?: string | undefined; readonly environment?: string | undefined };

/**
 * The one Environment `scope` names, by Project and Environment name. A name left out matches any, so it may go only when
 * one Environment fits; otherwise the refusal names the choices.
 */
export const findEnvironment = Effect.fn("EnvironmentPlaces.find")(function* (organizationId: string, scope: EnvironmentScope) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ environmentId: environmentPlace.environmentId, project: environmentPlace.project, environment: environmentPlace.environment })
    .from(environmentPlace)
    .where(and(
      eq(environmentPlace.organizationId, organizationId),
      ...(scope.project === undefined ? [] : [eq(environmentPlace.project, scope.project)]),
      ...(scope.environment === undefined ? [] : [eq(environmentPlace.environment, scope.environment)]),
    ))
    .orderBy(environmentPlace.project, environmentPlace.environment);
  const [only, ...more] = rows;
  if (only !== undefined && more.length === 0) return { ok: true, found: only } as const;
  if (only === undefined) {
    const named = [scope.project, scope.environment].filter((name) => name !== undefined).join("/");
    return refused("not_found", named === "" ? "This Organization has no Environment Cloud knows." : `No Environment ${named} in this Organization.`);
  }
  return refused("invalid_argument", `Name the Project and Environment: ${rows.map((row) => `${row.project}/${row.environment}`).join(", ")}.`);
});
