import "@tanstack/react-start/server-only";
import type { MachineId } from "@ployz/sdk";
import { and, asc, eq, inArray } from "drizzle-orm";
import { Effect } from "effect";
import { machineEnrollmentToken, organizationMachine } from "#/modules/machines/tables";
import { OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";

/** Each of `machines` by the name Cloud keeps for it, else the name it enrolled under; absent when Cloud knows neither. */
export const serverNames = Effect.fn("Machines.serverNames")(function* (organizationId: string, machines: readonly MachineId[]) {
  if (machines.length === 0) return new Map<MachineId, string>();
  const { drizzle } = yield* Database;
  const claimed = yield* drizzle.select({ machine: machineEnrollmentToken.claimedMachineId, name: machineEnrollmentToken.claimedName })
    .from(machineEnrollmentToken).where(and(
      eq(machineEnrollmentToken.organizationId, organizationId),
      inArray(machineEnrollmentToken.claimedMachineId, [...machines]),
    )).orderBy(asc(machineEnrollmentToken.claimedAt));
  const kept = yield* drizzle.select({ machine: organizationMachine.machineId, name: organizationMachine.machineName })
    .from(organizationMachine).where(and(eq(organizationMachine.organizationId, organizationId), inArray(organizationMachine.machineId, [...machines])));
  const named = (rows: readonly { machine: MachineId | null; name: string | null }[]) =>
    new Map(rows.flatMap(({ machine, name }) => machine === null || !name ? [] : [[machine, name] as const]));
  const keptNames = named(kept);
  const claimedNames = named(claimed);
  return new Map(machines.flatMap((machine) => {
    const name = keptNames.get(machine) ?? claimedNames.get(machine);
    return name === undefined ? [] : [[machine, name] as const];
  }));
});

/** Each Server's name by id, as the Cluster lists them now; none when it can't be reached. */
export const observeServerNames = (organizationId: string) =>
  Effect.gen(function* () {
    const session = yield* (yield* OrganizationRuntime).open(organizationId);
    if (session.status !== "connected") return new Map<string, string>();
    const { machines } = yield* session.connected.listMachines().pipe(Effect.timeout(RUNTIME_ROWS_TIMEOUT_MS));
    return new Map<string, string>(machines.map(({ machine }) => [machine.id, machine.name]));
  }).pipe(Effect.scoped, Effect.orElseSucceed(() => new Map<string, string>()));
