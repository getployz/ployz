/** @data-source remote: which of your trusted passkeys lack a copy of the held Sealing Key, and the copies that can recover an awaited one; asked of the Servers live */
import { queryOptions } from "@tanstack/react-query";
import { readPasskeyCopySetupFn, readPasskeyRecoveryFn } from "./passkey-copy.functions";

export type PasskeyRecovery = NonNullable<Awaited<ReturnType<typeof readPasskeyRecoveryFn>>>;

export function passkeyCopySetupQueryOptions(organizationSlug: string, sealingKey: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "passkey-copy-setup", sealingKey] as const,
    queryFn: () => readPasskeyCopySetupFn({ data: { organizationSlug } }),
    staleTime: 5 * 60_000,
  });
}

export function passkeyRecoveryQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "passkey-recovery"] as const,
    queryFn: () => readPasskeyRecoveryFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}
