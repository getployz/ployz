import "@tanstack/react-start/server-only";
import type { Machine, RuntimeView } from "@ployz/sdk";
import { Effect } from "effect";
import { viewServers, requirements, serversLacking, type Requirement } from "#/modules/runtime/daemon-compat";
import { clusterRead, OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

/** The Servers `include` picks from `view`, every one by default, whose records say they can't run EnsureContainer. */
export const lackingEnsure = (view: RuntimeView | null, include?: (machine: Machine) => boolean) =>
  serversLacking(viewServers(view, include), requirements.ensureContainer);

export type ServersLacking = { readonly checked: true; readonly lacking: readonly string[] } | { readonly checked: false };

const unchecked: ServersLacking = { checked: false };
const SERVERS_CHECK_CLUSTER_BUDGET_MS = 5_000;

export const serversLackingIn = (organizationId: string, requirement: Requirement) => Effect.gen(function* () {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status === "no_connection") return { checked: true, lacking: [] } satisfies ServersLacking;
  if (session.status !== "connected") return unchecked;
  const view = yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS).pipe(clusterRead);
  if (incompleteKeys(view, "machine").length > 0) return unchecked;
  return { checked: true, lacking: serversLacking(viewServers(view), requirement) } satisfies ServersLacking;
}).pipe(Effect.scoped, withClusterBudget(SERVERS_CHECK_CLUSTER_BUDGET_MS), Effect.orElseSucceed(() => unchecked));

export const serversLackingEnsure = (organizationId: string) => serversLackingIn(organizationId, requirements.ensureContainer);
