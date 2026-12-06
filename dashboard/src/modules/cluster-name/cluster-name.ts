import { Schema } from "effect";

export const CLUSTER_NAME_MAX = 63;

export const CLUSTER_NAME_RULE = `Use up to ${CLUSTER_NAME_MAX} lowercase letters, digits and hyphens. Start and end with a letter or digit.`;

const LABEL = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/u;

/** One DNS label, as the Engine's `ClusterName` takes it. */
export const ClusterName = Schema.String.check(
  Schema.isMaxLength(CLUSTER_NAME_MAX, { message: CLUSTER_NAME_RULE }),
  Schema.isPattern(LABEL, { message: CLUSTER_NAME_RULE }),
);

/** Why `name` can't be a Cluster Name, or null when it can. */
export function clusterNameProblem(name: string) {
  return name.length <= CLUSTER_NAME_MAX && LABEL.test(name) ? null : CLUSTER_NAME_RULE;
}

/** The name a first Server founds the Cluster with when nobody chose one: the Organization slug, cut to one DNS label. */
export const defaultClusterName = (organizationSlug: string) =>
  organizationSlug.slice(0, CLUSTER_NAME_MAX).replace(/-+$/u, "");

/** The Org Store's view of the Organization's Cluster Name, keyed by Organization ID. */
export type ClusterNameRow = {
  readonly id: string;
  readonly name: string;
  /** The name a Server last confirmed the Cluster holds; null until one does, or once a set went unanswered. */
  readonly appliedName: string | null;
  /** Why the Cluster refused `name`; null unless it did. */
  readonly refusal: string | null;
};

export type ClusterServers = "unfounded" | "offline" | "online";

export type ClusterNameView =
  | { readonly state: "current" | "applying" | "waiting"; readonly name: string }
  | { readonly state: "refused"; readonly name: string; readonly refusal: string }
  /** The Cluster was founded before Cloud named Clusters, and nobody named it since. */
  | { readonly state: "unset"; readonly name: null };

export function clusterNameView(row: ClusterNameRow | undefined, organizationSlug: string, servers: ClusterServers): ClusterNameView {
  if (row === undefined) return servers === "unfounded" ? { state: "current", name: defaultClusterName(organizationSlug) } : { state: "unset", name: null };
  if (row.refusal !== null) return { state: "refused", name: row.name, refusal: row.refusal };
  if (row.appliedName === row.name || servers === "unfounded") return { state: "current", name: row.name };
  return { state: servers === "online" ? "applying" : "waiting", name: row.name };
}

export const RenameClusterInput = Schema.Struct({ organizationSlug: Schema.String, name: ClusterName });
