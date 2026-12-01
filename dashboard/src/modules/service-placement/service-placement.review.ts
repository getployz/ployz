import type { JsonValue } from "@ployz/sdk";
import type { ChangeGroup } from "#/modules/config-store/store-deployments";
import { replicaRows } from "#/modules/config-store/replica-rows";
import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { placementChanges, planCopies, stepText, type PlanServer, type ServicePlacement } from "./service-placement";

export type ReviewService = {
  readonly id: string;
  readonly name: string;
  readonly isNew: boolean;
  readonly replicas: JsonValue;
  /** The Servers its copies run on now, one entry per copy. */
  readonly copies: readonly string[];
};

/** Each Service whose staged placement differs from the deployed one, as Details groups: its changed settings, then the plan. */
export function previewGroups({ services, staged, deployedOf, keyOf, servers, home, runsOn }: {
  services: readonly ReviewService[];
  staged: Readonly<Record<string, ServicePlacement>>;
  deployedOf: (key: string) => ServicePlacement;
  keyOf: (serviceId: string) => string;
  servers: readonly { readonly name: string; readonly region: string | null; readonly pool: string; readonly acceptsServices: boolean }[];
  home: string;
  runsOn: (service: string) => readonly string[];
}): ChangeGroup[] {
  const plan: PlanServer[] = servers.map((server) => ({ ...server, region: server.region ?? DEFAULT_REGION }));
  return services.flatMap((service): ChangeGroup[] => {
    const key = keyOf(service.id);
    const placement = staged[key];
    if (placement === undefined) return [];
    const general = replicaRows(service.replicas, home);
    const changes = placementChanges(deployedOf(key), placement, general);
    if (changes.length === 0) return [];
    const rows = [...(placement.noGeneral ? [] : general.map((row) => ({ ...row, pool: "" }))), ...placement.pooled];
    const steps = planCopies({ servers: plan, copies: service.copies, rows, placement, isNew: service.isNew, runsOn }).map(stepText);
    const row = (label: string, currentValue: string, newValue: string, extra: { steps?: readonly string[] } = {}) => ({
      changeKey: `${key}:${label}`, label, name: label, variable: false, kind: "update" as const, path: label, row: null,
      currentValue, newValue, canDiscard: true, ...extra,
    });
    return [{
      owner: "preview",
      nodeType: "service",
      nodeId: service.id,
      nodeName: service.name,
      discardPath: key,
      row: null,
      lifecycle: "update",
      changeCount: changes.length,
      restarts: [],
      canDiscard: true,
      rows: [
        ...changes.map(({ label, before, after }) => row(label, before, after)),
        { ...row("Plan", "", ""), canDiscard: false, steps },
      ],
    }];
  });
}
