import { useQuery } from "@tanstack/react-query";
import { cannotApprove, type PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { pendingProposalsOptions, type ProposalView } from "#/modules/proposals/proposals.queries";
import { waitingAsksOptions, type WaitingAskView } from "#/modules/deploy-asks/deploy-asks.queries";

export type WaitingDeploy = { readonly project: string; readonly environment: string; readonly count: number; readonly client: string; readonly askedAt: string };

export type NeedsYou = { readonly proposals: readonly ProposalView[]; readonly joins: readonly PendingJoin[]; readonly deploys: readonly WaitingDeploy[] };

export const waitingDeploys = (asks: readonly WaitingAskView[]): WaitingDeploy[] => {
  const byPlace = new Map<string, WaitingDeploy>();
  for (const ask of asks) {
    const key = `${ask.project}/${ask.environment}`;
    const count = ask.count + (ask.upload && ask.count === 0 ? 1 : 0);
    const seen = byPlace.get(key);
    byPlace.set(key, seen === undefined
      ? { project: ask.project, environment: ask.environment, count, client: ask.asker.client, askedAt: ask.askedAt }
      : { ...seen, count: seen.count + count });
  }
  return [...byPlace.values()];
};

export const approvable = (pending: PendingJoin) => !pending.cliApproving && cannotApprove(pending) === null;

export function useNeedsYou(organizationSlug: string): NeedsYou {
  const proposals = useQuery(pendingProposalsOptions(organizationSlug)).data ?? [];
  const claimsLiveUntil = useQuery({ ...claimsLiveQueryOptions(organizationSlug), retry: false }).data ?? null;
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, claimsLiveUntil), enabled: claimsLiveUntil !== null, retry: false }).data;
  const asks = useQuery(waitingAsksOptions(organizationSlug)).data ?? [];
  return { proposals, joins: claimsLiveUntil === null ? [] : (joins ?? []).filter(approvable), deploys: waitingDeploys(asks) };
}

export const needsYouCount = ({ proposals, joins, deploys }: NeedsYou) => proposals.length + joins.length + deploys.length;
