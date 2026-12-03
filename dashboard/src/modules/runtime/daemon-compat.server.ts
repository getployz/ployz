import "@tanstack/react-start/server-only";
import type { Machine, MachineId, RuntimeView } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { Effect } from "effect";
import { organizationMachine } from "#/modules/machines/tables";
import { viewServers, requirements, serversLacking, serverSupports, type Requirement } from "#/modules/runtime/daemon-compat";
import { OrganizationRuntime, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { entryLackingRuntimeRows } from "#/modules/runtime/ployz.server";
import { incompleteKeys } from "#/modules/runtime/runtime-view";
import { Database } from "#/server/database.server";

/** The Servers `include` picks from `view`, every one by default, whose records say they can't run EnsureContainer. */
export const lackingEnsure = (view: RuntimeView | null, include?: (machine: Machine) => boolean) =>
  serversLacking(viewServers(view, include), requirements.ensureContainer);

export type ServersLacking = { readonly checked: true; readonly lacking: readonly string[] } | { readonly checked: false };

const unchecked: ServersLacking = { checked: false };
const SERVERS_CHECK_CLUSTER_BUDGET_MS = 5_000;

export const serversLackingIn = (organizationId: string, requirement: Requirement) => Effect.gen(function* () {
  const read = yield* (yield* OrganizationRuntime).rows(organizationId);
  if (read.kind === "unpaired") return { checked: true, lacking: [] } satisfies ServersLacking;
  if (read.kind === "unreachable" || incompleteKeys(read.view, "machine").length > 0) return unchecked;
  return { checked: true, lacking: serversLacking(viewServers(read.view), requirement) } satisfies ServersLacking;
}).pipe(withClusterBudget(SERVERS_CHECK_CLUSTER_BUDGET_MS), Effect.catch((error) => {
  const entry = entryLackingRuntimeRows(error);
  return entry === null ? Effect.succeed(unchecked) : recordedName(organizationId, entry).pipe(
    Effect.map((name): ServersLacking => ({ checked: true, lacking: [name] })));
}));

const recordedName = (organizationId: string, machineId: MachineId) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ name: organizationMachine.machineName }).from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.machineId, machineId))).limit(1);
  return row?.name ?? "one of your servers";
}).pipe(Effect.orElseSucceed(() => "one of your servers"));

/** Whether a Server of the Organization's Cluster lists the capability; null when Cloud can't read every Server. */
export const someServerSupports = (organizationId: string, requirement: Requirement) => Effect.gen(function* () {
  const read = yield* (yield* OrganizationRuntime).rows(organizationId);
  if (read.kind === "unpaired") return false;
  if (read.kind === "unreachable" || incompleteKeys(read.view, "machine").length > 0) return null;
  return viewServers(read.view).some((machine) => serverSupports(machine, requirement) === true);
}).pipe(withClusterBudget(SERVERS_CHECK_CLUSTER_BUDGET_MS), Effect.orElseSucceed(() => null));

export const serversLackingEnsure = (organizationId: string) => serversLackingIn(organizationId, requirements.ensureContainer);
