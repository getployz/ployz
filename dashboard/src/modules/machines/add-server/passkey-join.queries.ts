/** @data-source remote: Servers waiting for a passkey to approve their join, read when the Servers page opens or its window regains focus, and polled every 5s only while a Server holds a claimed enrollment token it hasn't joined with or a join is shown; until when such a token lives, read once and again when the change stream names a token or pairing change; and the passkey an install line carries, read fresh each time an install command is shown */
import { queryOptions } from "@tanstack/react-query";
import { defineChange } from "#/collections/change-log/declare";
import { claimsLiveUntilServerFn, pendingPasskeyJoinsServerFn } from "#/modules/machines/add-server/passkey-join.functions";
import { installKeyServerFn } from "#/modules/passkeys/passkeys.functions";

const PENDING_POLL_MS = 5_000;

export const pendingJoinsKey = (organizationSlug: string) => ["pending-joins", organizationSlug] as const;
const claimsLiveKey = (organizationSlug: string) => ["claims-live", organizationSlug] as const;

export const claimsLiveChange = defineChange({
  name: "claims_live",
  sources: ["machine_enrollment_token", "organization_pairing"],
  invalidate: (organizationSlug, scope) => void scope.queryClient.invalidateQueries({ queryKey: claimsLiveKey(organizationSlug) }),
});

export function claimsLiveQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: claimsLiveKey(organizationSlug),
    queryFn: () => claimsLiveUntilServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
    initialData: null,
    initialDataUpdatedAt: 0,
  });
}

const joinMayWait = (shown: number, claimsLiveUntil: Date | null) =>
  shown > 0 || (claimsLiveUntil !== null && Date.now() < claimsLiveUntil.getTime());

export function pendingJoinsQueryOptions(organizationSlug: string, claimsLiveUntil: Date | null) {
  return queryOptions({
    queryKey: pendingJoinsKey(organizationSlug),
    queryFn: () => pendingPasskeyJoinsServerFn({ data: { organizationSlug } }),
    staleTime: PENDING_POLL_MS,
    refetchInterval: (query) => (joinMayWait(query.state.data?.length ?? 0, claimsLiveUntil) ? PENDING_POLL_MS : false),
  });
}

export function installKeyQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["install-key", organizationSlug] as const,
    queryFn: () => installKeyServerFn({ data: { organizationSlug } }),
    staleTime: 0,
  });
}
