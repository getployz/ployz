import { Schema } from "effect";
import { OrganizationSlug } from "#/modules/organization/organization-state";

export const TRAFFIC_PLANS = ["public", "tunnel"] as const;
export type TrafficPlanKind = typeof TRAFFIC_PLANS[number];

/**
 * How the default Cluster's Servers take web traffic: ports 80 and 443 open, or a Cloudflare Tunnel on `zone`. Chosen
 * before the Cluster exists, so its first Server founds with the right doors; kept by Organization until there are more Clusters.
 */
export const TrafficPlan = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("public") }),
  Schema.Struct({ kind: Schema.Literal("tunnel"), zone: Schema.String.check(Schema.isPattern(/^[a-z0-9.-]+\.[a-z0-9-]+$/u)) }),
]);
export type TrafficPlan = typeof TrafficPlan.Type;

export const ChooseTrafficInput = Schema.Struct({ organizationSlug: OrganizationSlug, plan: TrafficPlan });
export const FinishSetupInput = Schema.Struct({ organizationSlug: OrganizationSlug });

/** The Org Store's row for an Organization's Setup, keyed by Organization ID. */
export type OrganizationSetupRow = {
  readonly id: string;
  readonly traffic: TrafficPlanKind | null;
  readonly tunnelZone: string | null;
  readonly completed: boolean;
};

export function trafficPlanOf(row: Pick<OrganizationSetupRow, "traffic" | "tunnelZone"> | undefined): TrafficPlan | null {
  if (row?.traffic === "public") return { kind: "public" };
  if (row?.traffic === "tunnel" && row.tunnelZone !== null) return { kind: "tunnel", zone: row.tunnelZone };
  return null;
}

/** Why onboarding can't finish yet; null when it can. `cluster`: a Cluster exists, so its doors are chosen already. */
export function finishRefusal(facts: { readonly cluster: boolean; readonly plan: TrafficPlan | null }) {
  if (!facts.cluster && facts.plan === null) return "Choose how visitors reach your apps first.";
  return null;
}
