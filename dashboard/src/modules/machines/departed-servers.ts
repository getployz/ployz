import type { MachineId, RuntimeView } from "@ployz/sdk";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

/**
 * How long a Server Cloud holds a row for may go unlisted before Cloud reads it as departed: its row is saved only
 * once it joined, so this covers replication reaching the Server the rows were read from.
 */
export const DEPARTED_GRACE_MS = 5 * 60_000;

type Held = { readonly machineId: MachineId; readonly updatedAt: Date };
type Membership = Pick<RuntimeView, "machines" | "incomplete">;

/** Whether `view` lists a Cluster whose every Server reads up and whose every Machine row decoded. */
export const wholeCluster = (view: Membership) => view.machines.length > 0 && incompleteKeys(view, "machine").length === 0
  && view.machines.every(({ membership }) => membership === "up");

/**
 * The Servers Cloud holds a row for that the Cluster no longer lists, as a person removed them from an approved device
 * without Cloud. Only rows in which every listed Server reads up and no Machine row is incomplete count, so a
 * partitioned entry, one still catching up, or one whose row didn't decode drops nothing. `held` are rows Cloud's own removal runs on, or saved within the grace: they wait.
 */
export function departedServers(
  rows: readonly Held[],
  view: Membership,
  now: Date,
) {
  const listed = new Set<string>(view.machines.map(({ machine }) => machine.id));
  const unlisted = wholeCluster(view) ? rows.filter((row) => !listed.has(row.machineId)) : [];
  const waits = (row: Held) => now.getTime() - row.updatedAt.getTime() < DEPARTED_GRACE_MS;
  return {
    departed: unlisted.filter((row) => !waits(row)).map((row) => row.machineId),
    held: unlisted.filter(waits).map((row) => row.machineId),
  };
}
