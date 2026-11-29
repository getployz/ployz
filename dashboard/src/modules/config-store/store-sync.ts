import type { BranchView, EnvironmentRemoval, RowId, SyncRow } from "@ployz/sdk";
import { plural } from "#/lib/plural";

/** The rows by node, in the Store's order: a section each. */
export function syncSections(rows: readonly SyncRow[]) {
  const sections = new Map<string, Pick<SyncRow, "node" | "kind"> & { rows: SyncRow[] }>();
  for (const row of rows) {
    const section = sections.get(row.node) ?? { node: row.node, kind: row.kind, rows: [] };
    section.rows.push(row);
    sections.set(row.node, section);
  }
  return [...sections.values()];
}

/**
 * What a Sync brings in: every row the Store ticks but those the user unticked. A row `requires` its new node, so
 * leaving the node out leaves it out; with the node in, each can still be left out on its own.
 */
export function syncPicks(rows: readonly SyncRow[], unticked: ReadonlySet<RowId>) {
  const left = (row: RowId) => unticked.has(row) || !rows.some((one) => one.row === row && one.ticked);
  return rows.filter((row) => !left(row.row) && !(row.requires !== null && left(row.requires)));
}

/**
 * What the Sync button says, where its Sync comes from (`from`), and the count it shows, if that's what it says.
 */
export type SyncButtonState = { label: string; from: string; count: number | null };

/**
 * The Sync button's words, the first that applies: a shutdown under way or failed, Off, then what a Sync from the
 * Parent brings in (`changes`, none until it loads). A PR Environment shuts down until its next push; any other Branch
 * comes off the Servers to close.
 */
export function syncButtonState(branch: Pick<BranchView, "parent" | "pull_request">, removal: EnvironmentRemoval | null, changes: number | null): SyncButtonState {
  const shuts = branch.pull_request !== null;
  const say = (label: string, count: number | null = null) => ({ label, from: branch.parent, count });
  if (removal?.kind === "pending" || removal?.in_flight) return say(shuts ? "Shutting down" : "Closing");
  if (removal?.status === "applied") return say(shuts ? "Off" : "Closing");
  if (removal) return say(shuts ? "Shutdown failed" : "Closing failed");
  return changes ? say("Sync", changes) : say(changes === 0 ? "In sync" : "Sync");
}

const DAY = 24 * 60 * 60;

/** "Closes in 3 days" from when the Store closes an idle Branch (seconds since the epoch); never less than a day. */
export function closesIn(closesAt: number, now = Date.now() / 1000) {
  return `Closes in ${plural(Math.max(1, Math.ceil((closesAt - now) / DAY)), "day")}`;
}
