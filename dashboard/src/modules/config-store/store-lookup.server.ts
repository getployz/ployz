import "@tanstack/react-start/server-only";
import type { EnvironmentAsks, EnvironmentRef, OwnedNamespace } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { readStore } from "#/modules/config-store/config-store.server";
import { StoreRefused } from "#/lib/refusal";
import { dockerVolumeName } from "#/modules/runtime/naming";
import { Database } from "#/server/database.server";
import { Conflict } from "#/server/public-error";

/** Every Namespace the Organization owns, with the Project and Environment it belongs to. */
export const owners = (organizationId: string) =>
  readStore(organizationId, { query: "namespaces" }).pipe(Effect.map(({ namespaces }) => namespaces));

/**
 * The Store refused to read an Environment back: its rows were written by a newer Cloud, or damaged. Matches
 * `error::corrupt` in ployz-store by its prefix. Whatever needs every
 * Environment's Volumes still refuses, naming the Environment and the way out.
 */
export const unreadable = <E>(error: E) =>
  error instanceof StoreRefused && error.code === "internal" && error.message.startsWith("The Config Store holds an unreadable");

export const unreadableEnvironment = ({ project, environment }: { readonly project: string; readonly environment: string }) => new Conflict({
  userFacing: true,
  message: `Ployz Cloud can't read ${project}/${environment} from the Config Store, so it can't tell where that Environment's Volumes are. If Ployz Cloud was rolled back below the release that last wrote it, roll it forward, then try again; otherwise contact support.`,
});

/** The ID of the Environment `environment` names, as the Store resolves it. */
export const environmentIdOf = Effect.fn("ConfigStore.environmentIdOf")(function* (organizationId: string, environment: EnvironmentRef) {
  const view = yield* readStore(organizationId, { query: "environment", environment, path: null, all: false });
  return view.environment.id;
});

/** The ID of the Environment that owns each of the Organization's Namespaces, by Namespace. */
export const namespaceEnvironments = Effect.fn("ConfigStore.namespaceEnvironments")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.execute<{ namespace: string; environment_id: string }>(sql`
    select namespace, environment_id from config_namespace where organization_id = ${organizationId}`, "objects");
  return new Map(rows.map((row) => [row.namespace, row.environment_id]));
});

/**
 * The Namespace Environment `environmentId` owns, or null before its first Deploy. Read by ID, so no other Environment
 * is read on the way: one the Store can't read fails only its own lookups.
 */
export const ownerOf = Effect.fn("ConfigStore.ownerOf")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [owned] = yield* drizzle.execute<OwnedNamespace>(sql`
    select n.namespace, p.name as project, e.name as environment
    from config_namespace n
      join config_environment e on e.id = n.environment_id
      join config_project p on p.id = e.project_id
    where n.organization_id = ${organizationId} and n.environment_id = ${environmentId}`, "objects");
  return owned ?? null;
});

/**
 * The Namespace and runtime name of a Service in an Environment, with where it lives as `project/environment`, or null
 * when the Environment has no such Service.
 */
export const findService = Effect.fn("ConfigStore.findService")(function* (organizationId: string, environmentId: string, service: string) {
  const known = yield* environmentServices(organizationId, environmentId);
  if (known === null) return null;
  const runtime = known.services[service];
  if (runtime === undefined) return null;
  return { namespace: known.namespace, project: known.project, environment: known.environment, runtime, place: `${known.project}/${known.environment}` };
});

/**
 * The Namespace Environment `environmentId` owns and each deployed Service's runtime name by its name now, read fresh
 * from the Store, so a stored copy of either can be checked against it. Null before the Environment's first Deploy.
 */
export const environmentServices = Effect.fn("ConfigStore.environmentServices")(function* (organizationId: string, environmentId: string) {
  const owned = yield* ownerOf(organizationId, environmentId);
  if (owned === null) return null;
  const view = yield* readStore(organizationId, { query: "namespace", environment: { project: owned.project, environment: owned.environment } });
  // A rename between the two reads can put another Environment under these names.
  if (view.environment.id !== environmentId) return null;
  return { namespace: owned.namespace, project: owned.project, environment: owned.environment, services: view.services };
});

/**
 * The Docker names of the Volumes a Service mounts in Working State, by the Namespace and runtime name its containers
 * carry. None when the Organization owns no such Namespace.
 */
export const serviceVolumes = Effect.fn("ConfigStore.serviceVolumes")(function* (organizationId: string, namespace: string, runtime: string) {
  const owned = (yield* owners(organizationId)).find((row) => row.namespace === namespace);
  if (owned === undefined) return [];
  const environment = { project: owned.project, environment: owned.environment };
  const [{ services }, { volumes }] = yield* Effect.all([
    readStore(organizationId, { query: "namespace", environment }),
    readStore(organizationId, { query: "volumes", environment }),
  ]);
  const named = new Set(Object.entries(services).flatMap(([name, running]) => running === runtime ? [name] : []));
  return volumes.filter((volume) => volume.mounts.some((mount) => named.has(mount.service))).map((volume) => dockerVolumeName(namespace, volume.id));
});

/**
 * Every variable name the Store ever held Sealed in the Environment that owns `namespace`, plus every template that
 * reads one, for scrubbing its Containers' logs. Null when the Organization owns no such Namespace, so the reader scrubs every value.
 */
export const sealedNames = Effect.fn("ConfigStore.sealedNames")(function* (organizationId: string, namespace: string) {
  const owned = (yield* owners(organizationId)).find((row) => row.namespace === namespace);
  if (owned === undefined) return null;
  const { names } = yield* readStore(organizationId, { query: "sealed_names", environment: { project: owned.project, environment: owned.environment } });
  return names;
});

/** Environment `environmentId`'s settings for what asks first, or null when the Organization has no such Environment. */
export const environmentAsks = Effect.fn("ConfigStore.environmentAsks")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<EnvironmentAsks>(sql`
    select agent_deploys, destructive_deploys from config_environment
    where organization_id = ${organizationId} and id = ${environmentId}`, "objects");
  return row ?? null;
});
