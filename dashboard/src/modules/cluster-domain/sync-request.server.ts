import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { clusterDomainSyncRequested } from "#/modules/cluster-domain/cluster-domain.events";
import { onIngressChange } from "#/modules/cluster-domain/ingress-running";
import { type InngestClient, sendInngestEvent } from "#/modules/inngest/client";
import type { RuntimeHubHook } from "#/modules/runtime/runtime-hub.server";
import { rowsOf } from "#/modules/runtime/runtime.collection";

/** Ask for a Cluster Domain sync and let the caller see a failed send. */
export const sendClusterDomainSyncRequest = (organizationId: string) =>
  sendInngestEvent(clusterDomainSyncRequested.create({ organizationId }));

/** Ask for a Cluster Domain sync. A lost request only waits for the hourly sync, so a failed send is logged and dropped. */
export const requestClusterDomainSync = (organizationId: string) =>
  sendClusterDomainSyncRequest(organizationId).pipe(
    Effect.catch((error) => Effect.logWarning("Cluster Domain sync request failed; the hourly sync covers it.", error)),
  );

/**
 * The runtime hubs' hook: asks for a Cluster Domain sync whenever the Ingress Proxy moves. `run` sends the request off
 * the hub's message, which never waits on it.
 */
export const clusterDomainSyncHook = (run: (request: Effect.Effect<void, never, InngestClient>) => void): RuntimeHubHook => (organizationId) => {
  const watch = onIngressChange(() => run(requestClusterDomainSync(organizationId)));
  return (rows, ops) => {
    // Every ready calls it, even with no ops, so an empty Cluster is the baseline its first Ingress Proxy moves from.
    if (ops.length > 0 && !ops.some((op) => op.kind === "container")) return;
    watch(rowsOf([...rows.values()], "container"));
  };
};
