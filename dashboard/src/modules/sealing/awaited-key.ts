/** A Server's reported sealing, as both the SDK and the runtime collection carry it. */
type ReportedSealing = { readonly kind: string; readonly public_key?: string } | null | undefined;

/**
 * The one key the Servers wait for, while none holds it; null otherwise. A Server may already hold a new key, as after a
 * Start fresh that failed partway, so a retry carries that key to the rest.
 */
export function awaitedSealingKey(sealings: readonly ReportedSealing[]): string | null {
  const awaited = new Set(sealings.flatMap((sealing) =>
    sealing?.kind === "awaits_recovery" && sealing.public_key !== undefined ? [sealing.public_key] : []));
  const [key] = awaited;
  if (awaited.size !== 1 || key === undefined) return null;
  return sealings.some((sealing) => sealing?.kind === "held" && sealing.public_key === key) ? null : key;
}
