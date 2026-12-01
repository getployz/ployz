import type { MachineId, RuntimeView } from "@ployz/sdk";

export function sealingHolders(rows: Pick<RuntimeView, "machines">) {
  const held: MachineId[] = [];
  const lacking: MachineId[] = [];
  for (const { machine } of rows.machines) {
    const kind = machine.runtime.sealing?.kind;
    if (kind === "held") held.push(machine.id);
    else if (kind === "needs_access" || kind === "awaits_recovery") lacking.push(machine.id);
  }
  return { held, lacking };
}
