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

export type SetupStep = "traffic" | "server" | "github" | "app";

/** What Setup knows: each fact comes from where Cloud keeps it, never from the page. */
export type SetupFacts = {
  /** A Cluster exists, so its doors are chosen already and Servers › Public networking changes them. */
  readonly cluster: boolean;
  readonly plan: TrafficPlan | null;
  readonly servers: number;
  readonly githubAccounts: number;
};

/** Each step's state, and the one step Setup opens: the first required step not done, else the first optional one left. */
export function setupProgress(facts: SetupFacts, skipped: ReadonlySet<SetupStep>) {
  const done = {
    traffic: facts.cluster || facts.plan !== null,
    server: facts.servers > 0,
    github: facts.githubAccounts > 0,
    app: false,
  } satisfies Record<SetupStep, boolean>;
  const order: readonly SetupStep[] = ["traffic", "server", "github", "app"];
  const next = order.find((step) => !done[step] && !skipped.has(step)) ?? "app";
  return { done, next, canFinish: done.traffic };
}

/** Why Setup can't finish yet, in the words the page and the server both use; null when it can. */
export function finishRefusal(facts: Pick<SetupFacts, "cluster" | "plan">) {
  if (!facts.cluster && facts.plan === null) return "Choose how visitors reach your apps first.";
  return null;
}
