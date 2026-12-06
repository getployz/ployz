import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { readStore } from "#/modules/config-store/config-store.server";
import { type PublicAddresses, publicAddressOf } from "#/modules/ingress/addresses";

/**
 * Every public address in the Cluster's Environments, deployed or not, with the Store's status for each. An
 * Environment the Store can't read is left out and the list says it's partial, so one bad Environment never hides the rest.
 */
export const listPublicAddresses = Effect.fn("IngressAddresses.list")(function* (organizationId: string) {
  const { projects } = yield* readStore(organizationId, { query: "projects" });
  const places = projects.flatMap(({ name, environments }) => environments.map((environment) => ({ project: name, environment })));
  const read = yield* Effect.forEach(places, (place) =>
    readStore(organizationId, { query: "domains", environment: place, service: null }).pipe(
      Effect.map(({ domains }) => domains.map((domain) => publicAddressOf(place, domain))),
      Effect.catch(() => Effect.succeed(null)),
    ), { concurrency: 4 });
  return {
    addresses: read.flatMap((addresses) => addresses ?? []),
    partial: read.some((addresses) => addresses === null),
  } satisfies PublicAddresses;
});
