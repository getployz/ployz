import { useQuery } from "@tanstack/react-query";
import { cannotApprove, type PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";

export type NeedsYou = { readonly joins: readonly PendingJoin[] };

export const approvable = (pending: PendingJoin) => !pending.cliApproving && cannotApprove(pending) === null;

export function useNeedsYou(organizationSlug: string): NeedsYou {
  const claimsLiveUntil = useQuery({ ...claimsLiveQueryOptions(organizationSlug), retry: false }).data ?? null;
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, claimsLiveUntil), enabled: claimsLiveUntil !== null, retry: false }).data;
  return { joins: claimsLiveUntil === null ? [] : (joins ?? []).filter(approvable) };
}

export const needsYouCount = ({ joins }: NeedsYou) => joins.length;
