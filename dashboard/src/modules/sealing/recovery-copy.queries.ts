/** @data-source remote: which of your trusted passkeys lack a copy of the held Sealing Key, how many Servers and copies hold it, and the copies of yours and your Devices that can recover an awaited one; asked of the Servers live */
import { queryOptions } from "@tanstack/react-query";
import { readKeyHoldersFn, readPasskeyCopySetupFn, readRecoveryFn } from "./recovery-copy.functions";

export type Recovery = NonNullable<Awaited<ReturnType<typeof readRecoveryFn>>>;
export type CopySetup = NonNullable<Awaited<ReturnType<typeof readPasskeyCopySetupFn>>>;

export function passkeyCopySetupQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "passkey-copy-setup"] as const,
    queryFn: () => readPasskeyCopySetupFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export function recoveryQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "recovery"] as const,
    queryFn: () => readRecoveryFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

export function keyHoldersQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["sealing", organizationSlug, "holders"] as const,
    queryFn: () => readKeyHoldersFn({ data: { organizationSlug } }),
    staleTime: 60_000,
  });
}
