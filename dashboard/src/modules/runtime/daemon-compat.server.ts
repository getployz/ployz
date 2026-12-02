import "@tanstack/react-start/server-only";
import type { Machine, RuntimeView } from "@ployz/sdk";
import { Effect } from "effect";
import { viewServers, requirements, serversLacking, type Requirement } from "#/modules/runtime/daemon-compat";
import { clusterRead, OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

/** The Servers `include` picks from `view`, every one by default, whose records say they can't run EnsureContainer. */
export const lackingEnsure = (view: RuntimeView | null, include?: (machine: Machine) => boolean) =>
  serversLacking(viewServers(view, include), requirements.ensureContainer);

/** The Servers whose records say they lack a capability, or that Cloud couldn't read every Server's record. */
export type ServersLacking = { readonly checked: true; readonly lacking: readonly string[] } | { readonly checked: false };

const unchecked: ServersLacking = { checked: false };

/**
 * The Servers whose records say they lack `requirement`. A Server whose record lists no capabilities is attempted, and
 * an Organization with no Cluster has none to name. Unchecked when the Cluster didn't answer within 5 seconds of Cluster
 * time, or answered without every Server's record.
 */
export const serversLackingIn = (organizationId: string, requirement: Requirement) => Effect.gen(function* () {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status === "no_connection") return { checked: true, lacking: [] } satisfies ServersLacking;
  if (session.status !== "connected") return unchecked;
  const view = yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS).pipe(clusterRead);
  if (incompleteKeys(view, "machine").length > 0) return unchecked;
  return { checked: true, lacking: serversLacking(viewServers(view), requirement) } satisfies ServersLacking;
}).pipe(Effect.scoped, withClusterBudget(5_000), Effect.orElseSucceed(() => unchecked));

/**
 * The Servers whose records say they can't run EnsureContainer. A Deploy's plan can create or remove a Container on any
 * Server, and Cloud only reads it as it runs, so a Deploy counts them all.
 */
export const serversLackingEnsure = (organizationId: string) => serversLackingIn(organizationId, requirements.ensureContainer);
