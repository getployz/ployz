import { useQuery } from "@tanstack/react-query";
import { cannotApprove, type PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { pendingProposalsOptions, type ProposalView } from "#/modules/proposals/proposals.queries";

export type NeedsYou = { readonly proposals: readonly ProposalView[]; readonly joins: readonly PendingJoin[] };

export const approvable = (pending: PendingJoin) => !pending.cliApproving && cannotApprove(pending) === null;

export function useNeedsYou(organizationSlug: string): NeedsYou {
  const proposals = useQuery(pendingProposalsOptions(organizationSlug)).data ?? [];
  // The shell's change stream refetches this on every connect, so a fetch on mount would only repeat it.
  const claimsLiveUntil = useQuery({ ...claimsLiveQueryOptions(organizationSlug), refetchOnMount: false, retry: false }).data ?? null;
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, claimsLiveUntil), enabled: claimsLiveUntil !== null, retry: false }).data;
  return { proposals, joins: claimsLiveUntil === null ? [] : (joins ?? []).filter(approvable) };
}

export const needsYouCount = ({ proposals, joins }: NeedsYou) => proposals.length + joins.length;
