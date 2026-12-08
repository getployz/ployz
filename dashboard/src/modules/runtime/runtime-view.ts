import type { MachineRow, RowKind, RuntimeView } from "@ployz/sdk";

/** The keys of `kind` whose replicated row exists but doesn't decode: a Machine or Container ID, a Volume's `{machine_id}/{name}`, a hostname. */
export const incompleteKeys = (view: Pick<RuntimeView, "incomplete">, kind: RowKind): string[] =>
  view.incomplete.flatMap((row) => row.kind === kind ? [row.key] : []);

/** Machines or Containers went unread, so the rows may be missing things. */
export const partialView = (view: Pick<RuntimeView, "incomplete">) =>
  view.incomplete.some((row) => row.kind === "machine" || row.kind === "container");

/**
 * The storage a Machine's record publishes. Null when its record carries no reading (a daemon before 0.4, or one that
 * hasn't read yet) or the reading couldn't tell: a reader treats it as a Server whose storage it couldn't observe.
 */
export const machineStorage = (row: Pick<MachineRow, "machine">): "stateless" | "ready" | "pool" | null =>
  row.machine.runtime.storage?.storage?.state ?? null;
