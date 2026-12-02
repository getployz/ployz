/** @data-source remote: Servers waiting for a passkey to approve their join, read when the Servers page opens and on focus, and polled every 5s only while a Server holds a claimed enrollment token it hasn't joined with or a join is shown; until when such a token lives, refetched when the change stream names a token or pairing change; and the passkey an install line carries, read fresh each time an install command is shown */
import { queryOptions } from "@tanstack/react-query";
import { defineChange } from "#/collections/change-log/declare";
import { joinsExpectedUntilServerFn, pendingPasskeyJoinsServerFn } from "#/modules/machines/add-server/passkey-join.functions";
import { installKeyServerFn } from "#/modules/passkeys/passkeys.functions";

const PENDING_POLL_MS = 5_000;

export const pendingJoinsKey = (organizationSlug: string) => ["pending-joins", organizationSlug] as const;
const joinsExpectedKey = (organizationSlug: string) => ["joins-expected", organizationSlug] as const;

/** A token's claim, join or expiry, or the Cluster founding, moves when a join can be waiting. */
export const joinsExpectedChange = defineChange({
  name: "joins_expected",
  sources: ["machine_enrollment_token", "organization_pairing"],
  invalidate: (organizationSlug, scope) => void scope.queryClient.invalidateQueries({ queryKey: joinsExpectedKey(organizationSlug) }),
});

/** Until when a Server that claimed an enrollment token can still draft a join, or null when none can. */
export function joinsExpectedQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: joinsExpectedKey(organizationSlug),
    queryFn: () => joinsExpectedUntilServerFn({ data: { organizationSlug } }),
    staleTime: 30_000,
  });
}

/** The joins waiting for approval, polled while one is shown or a join is expected before `joinsExpectedUntil`. */
export function pendingJoinsQueryOptions(organizationSlug: string, joinsExpectedUntil: string | null) {
  return queryOptions({
    queryKey: pendingJoinsKey(organizationSlug),
    queryFn: () => pendingPasskeyJoinsServerFn({ data: { organizationSlug } }),
    staleTime: PENDING_POLL_MS,
    refetchInterval: (query) => (query.state.data?.length ?? 0) > 0
      || (joinsExpectedUntil !== null && Date.now() < Date.parse(joinsExpectedUntil)) ? PENDING_POLL_MS : false,
  });
}

export function installKeyQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["install-key", organizationSlug] as const,
    queryFn: () => installKeyServerFn({ data: { organizationSlug } }),
    staleTime: 0,
  });
}
