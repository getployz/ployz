import "@tanstack/react-start/server-only";
import type { RuntimeView } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { Database } from "#/server/database.server";

export const recordMachineNames = Effect.fn("Machines.recordNames")(function* (
  organizationId: string,
  clusterKey: string,
  rows: Pick<RuntimeView, "machines">,
) {
  const named = new Map(rows.machines.flatMap(({ machine }) => machine.name === "" ? [] : [[machine.id, machine.name] as const]));
  if (named.size === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.execute(sql`
    update organization_machine m set machine_name = v.name
    from unnest(${sql.param([...named.keys()])}::text[], ${sql.param([...named.values()])}::text[]) as v(machine_id, name)
    where m.organization_id = ${organizationId} and m.cluster_key = ${clusterKey}
      and m.machine_id = v.machine_id and m.machine_name is distinct from v.name`);
});
