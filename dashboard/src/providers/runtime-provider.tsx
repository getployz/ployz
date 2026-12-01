import { useCollectionScope } from "#/collections/use-collection-scope";
import { createContext, use, useEffect } from "react";
import { decodeRuntimeEvent, getRuntimeRows, runtimeEventSchemas, type RuntimeEventName } from "#/modules/runtime/runtime.collection";
import { useRuntimeEvidence, useRuntimeServiceRecords } from "#/modules/runtime/use-runtime-lens";
import { buildRuntimeEventsUrl } from "#/providers/runtime-events-url";
import { liveStream } from "#/lib/live.stream";

const RuntimeContext = createContext<{ organizationSlug: string } | null>(null);

// SAFETY: the keys of the event schemas are the event names.
const EVENT_NAMES = Object.keys(runtimeEventSchemas) as RuntimeEventName[];

export function RuntimeProvider({
  organizationSlug,
  children,
}: {
  organizationSlug: string;
  children: React.ReactNode;
}) {
  const rows = getRuntimeRows(organizationSlug, useCollectionScope());

  // The stream reconnects itself. A loss, or an event this tab can't read, keeps the rows and marks them as the last
  // Cloud had; the next snapshot replaces them at once.
  useEffect(() => liveStream(buildRuntimeEventsUrl(organizationSlug), {
    on: Object.fromEntries(EVENT_NAMES.map((name) => [name, (event: MessageEvent<string>) => {
      const decoded = decodeRuntimeEvent(name, event.data);
      if (decoded === null) rows.lost();
      else rows.receive(decoded);
    }])),
    onLost: rows.lost,
  }), [organizationSlug, rows]);

  return (
    <RuntimeContext.Provider value={{ organizationSlug }}>
      {children}
    </RuntimeContext.Provider>
  );
}

function useRuntimeContext() {
  const context = use(RuntimeContext);
  if (!context) throw new Error("Runtime hooks must be used within RuntimeProvider");
  return context;
}

export function useRuntimeStatus() {
  const evidence = useRuntimeEvidence(useRuntimeContext().organizationSlug);
  return {
    lensStatus: evidence.lensStatus,
    // These are direct runtime fields. They deliberately do not imply
    // DNS publication, route binding, certificate use, or service health.
    certificates: evidence.certificates,
    published: evidence.published,
    incompleteIds: evidence.incompleteIds,
  };
}

/** Cloud let go of the cluster: no Server is left to watch until the stream says otherwise. */
export function useClusterReleased() {
  return getRuntimeRows(useRuntimeContext().organizationSlug, useCollectionScope()).released;
}

/** Read a direct Engine Service grouping by its exact `project/name` identity. */
export function useRuntimeService(identity: string) {
  const services = useRuntimeServiceRecords(useRuntimeContext().organizationSlug);
  return { runtime: services.find((service) => service.identity === identity) ?? null };
}

/** The Servers that run any copy in the Environment `namespace`: what a passkey grant for it names. */
export function useEnvironmentMachines(namespace: string | null) {
  const services = useRuntimeServiceRecords(useRuntimeContext().organizationSlug);
  if (namespace === null) return [];
  const prefix = `${namespace}/`;
  const copies = services.filter((service) => service.identity.startsWith(prefix))
    .flatMap((service) => [...service.containers, ...service.hookContainers]);
  return [...new Set(copies.map((copy) => copy.machineId))];
}
