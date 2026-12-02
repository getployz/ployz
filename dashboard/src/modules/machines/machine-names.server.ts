import "@tanstack/react-start/server-only";
import type { RuntimeView } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { Database } from "#/server/database.server";

/**
 * Keeps each enrolled Server's name as its Cluster reports it, the last report winning, so Cloud can name a Server
 * the Cluster can't currently answer for. A Server the rows leave out keeps the name Cloud has. One statement however
 * many Servers there are, and only the rows of the pairing the report came from.
 */
export const recordMachineNames = Effect.fn("Machines.recordNames")(function* (
  organizationId: string,
  generation: string,
  rows: Pick<RuntimeView, "machines">,
) {
  const named = new Map(rows.machines.flatMap(({ machine }) => machine.name === "" ? [] : [[machine.id, machine.name] as const]));
  if (named.size === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.execute(sql`
    update organization_machine m set machine_name = v.name
    from unnest(${sql.param([...named.keys()])}::text[], ${sql.param([...named.values()])}::text[]) as v(machine_id, name)
    where m.organization_id = ${organizationId} and m.cluster_key = ${generation}
      and m.machine_id = v.machine_id and m.machine_name is distinct from v.name`);
});
