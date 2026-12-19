import type { RuntimeView } from "@ployz/sdk";

/** The Ingress Proxy's Service identity. */
const INGRESS = "ployz-system/ingress";

const AT_REST = new Set(["created", "exited", "dead"]);

type Placed = { readonly machineId: string; readonly state: string | undefined };

const machinesWhere = (containers: readonly Placed[], counts: (state: string | undefined) => boolean) =>
  new Set(containers.flatMap((container) => counts(container.state) ? [container.machineId] : []));

const awake = (state: string | undefined) => state !== undefined && !AT_REST.has(state);

/** The Machines, by id, with an Ingress Proxy container a Deploy would leave alone: any not created, exited or dead. */
export function ingressAwakeOn(view: Pick<RuntimeView, "services">): Set<string> {
  const ingress = view.services.find((service) => service.identity === INGRESS);
  return machinesWhere(ingress?.containers.map((container) => ({ machineId: container.machine_id, state: container.runtime.state })) ?? [], awake);
}

/**
 * A watcher of the Container rows: calls `changed` each time the Machines running, or awake with, the Ingress Proxy
 * differ from the rows it saw before.
 */
export function onIngressChange(changed: () => void) {
  let before: string | undefined;
  return (containers: Iterable<{ readonly identity: string; readonly kind: string; readonly machineId: string; readonly runtime?: { readonly state: string } }>) => {
    const ingress = [...containers].flatMap((container) => container.identity === INGRESS && container.kind === "service_container"
      ? [{ machineId: container.machineId, state: container.runtime?.state }]
      : []);
    const now = `${[...machinesWhere(ingress, (state) => state === "running")].sort().join(",")}|${[...machinesWhere(ingress, awake)].sort().join(",")}`;
    if (before !== undefined && now !== before) changed();
    before = now;
  };
}
