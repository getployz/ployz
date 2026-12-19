import type { RowId } from "@ployz/sdk";
import { type EnvironmentListing, type EnvironmentRemoval, type SyncRow } from "#/modules/config-store/store-view-types";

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
 * Where a Sync into `name` can come from: every other Environment of the Project, the one it was copied from first
 * while it is still listed.
 */
export function syncPlaces(environments: readonly Pick<EnvironmentListing, "name" | "copied_from">[], name: string) {
  const others = environments.map((environment) => environment.name).filter((other) => other !== name);
  const source = environments.find((environment) => environment.name === name)?.copied_from;
  return source && others.includes(source) ? [source, ...others.filter((other) => other !== source)] : others;
}

/** The Sync button's words: on a PR Environment, a shutdown under way or failed, or Off, before Sync. */
export function syncButtonLabel(pullRequest: boolean, removal: EnvironmentRemoval | null) {
  if (!pullRequest || removal === null) return "Sync";
  if (removal.kind === "pending" || removal.in_flight) return "Shutting down";
  return removal.status === "applied" ? "Off" : "Shutdown failed";
}
