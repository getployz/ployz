type ReportedSealing = { readonly kind: string; readonly public_key?: string } | null | undefined;

export function awaitedSealingKey(sealings: readonly ReportedSealing[]): string | null {
  const awaited = new Set(sealings.flatMap((sealing) =>
    sealing?.kind === "awaits_recovery" && sealing.public_key !== undefined ? [sealing.public_key] : []));
  const [key] = awaited;
  if (awaited.size !== 1 || key === undefined) return null;
  return sealings.some((sealing) => sealing?.kind === "held" && sealing.public_key === key) ? null : key;
}

export function heldSealingKey(sealings: readonly ReportedSealing[]): string | null {
  const held = new Set(sealings.flatMap((sealing) =>
    sealing?.kind === "held" && sealing.public_key !== undefined ? [sealing.public_key] : []));
  const [key] = held;
  return held.size === 1 && key !== undefined ? key : null;
}
