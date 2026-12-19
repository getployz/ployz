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

/** Who holds the Sealing Key: Servers that keep it, and passkeys and Devices with a copy. */
export type KeyHolders = { readonly servers: number; readonly copies: number; readonly serversOnly: boolean };

/**
 * Count the copies a trusted passkey or Device holds, whether Cloud keeps it or a Server says it made it. Only Servers
 * hold the key when none do, unless a Server couldn't say (`reported` false), when no warning is earned.
 */
export function keyHolders(input: {
  readonly servers: number;
  readonly cloudCopies: readonly { readonly kind: "passkey" | "device"; readonly code: string }[];
  readonly trusted: { readonly passkeys: readonly string[]; readonly devices: readonly string[] };
  readonly serverCopies: readonly string[] | null;
}): KeyHolders {
  const trusted = (kind: "passkey" | "device", code: string) =>
    (kind === "passkey" ? input.trusted.passkeys : input.trusted.devices).includes(code);
  const codes = new Set([
    ...input.cloudCopies.filter(({ kind, code }) => trusted(kind, code)).map(({ code }) => code),
    ...(input.serverCopies ?? []),
  ]);
  return {
    servers: input.servers,
    copies: codes.size,
    serversOnly: input.servers > 0 && codes.size === 0 && input.serverCopies !== null,
  };
}
