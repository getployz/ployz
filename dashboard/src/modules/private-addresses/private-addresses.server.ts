import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { readStore } from "#/modules/config-store/config-store.server";
import { owners, unreadable } from "#/modules/config-store/store-lookup.server";
import type { PrivateAddress, PrivateAddresses } from "./private-addresses";

/** Every deployed Service's Private DNS name, in every Environment that has deployed. Read from the Config Store alone. */
export const readPrivateAddresses = Effect.fn("PrivateAddresses.read")(function* (organizationId: string) {
  const owned = yield* owners(organizationId);
  const views = yield* Effect.forEach(
    owned,
    (owner) => readStore(organizationId, { query: "namespace", environment: { project: owner.project, environment: owner.environment } }).pipe(
      Effect.map((view) => ({ owner, view })),
      Effect.catchIf(unreadable, () => Effect.succeed({ owner, view: null })),
    ),
    { concurrency: 4 },
  );
  const addresses: PrivateAddress[] = views.flatMap(({ owner, view }) => view === null ? [] : Object.entries(view.services).map(([service, name]) => ({
    project: owner.project,
    environment: owner.environment,
    namespace: view.namespace,
    service,
    name,
  })));
  addresses.sort((a, b) => a.project.localeCompare(b.project) || a.environment.localeCompare(b.environment) || a.service.localeCompare(b.service));
  return {
    addresses,
    unreadable: views.flatMap(({ owner, view }) => view === null ? [`${owner.project}/${owner.environment}`] : []),
  } satisfies PrivateAddresses;
});
