import { useQuery } from "@tanstack/react-query";
import { ProposalCard } from "#/components/agent-sidebar/proposal-card";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { cannotApprove, JoinApprovalRow, type PendingJoin } from "#/modules/machines/add-server/join-approval";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { pendingProposalsOptions, type ProposalView } from "#/modules/proposals/proposals.queries";

export type NeedsYou = { readonly proposals: readonly ProposalView[]; readonly joins: readonly PendingJoin[] };

export const approvable = (pending: PendingJoin) => !pending.cliApproving && cannotApprove(pending) === null;

export function useNeedsYou(organizationSlug: string): NeedsYou {
  const proposals = useQuery(pendingProposalsOptions(organizationSlug)).data ?? [];
  // The shell's change stream refetches this on every connect, so a fetch on mount would only repeat it.
  const claimsLiveUntil = useQuery({ ...claimsLiveQueryOptions(organizationSlug), refetchOnMount: false, retry: false }).data ?? null;
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, claimsLiveUntil), enabled: claimsLiveUntil !== null, retry: false }).data ?? [];
  return { proposals, joins: joins.filter(approvable) };
}

export const needsYouCount = ({ proposals, joins }: NeedsYou) => proposals.length + joins.length;

export function NeedsYouList({ organizationSlug, needs }: { organizationSlug: string; needs: NeedsYou }) {
  if (needsYouCount(needs) === 0) {
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>Nothing needs you</EmptyTitle>
          <EmptyDescription>Approvals show up here.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    );
  }
  return (
    <div className="flex flex-col gap-3">
      {needs.proposals.map((proposal) => <ProposalCard key={proposal.id} organizationSlug={organizationSlug} id={proposal.id} seed={proposal} />)}
      {needs.joins.length > 0 && (
        <section aria-labelledby="inbox-joins-heading" className="flex flex-col gap-2">
          <h2 id="inbox-joins-heading" className="text-sm font-semibold">Servers waiting to join</h2>
          <p className="text-xs text-muted-foreground">Approve a server only if you added it.</p>
          <ul className="flex flex-col divide-y rounded-lg border">
            {needs.joins.map((pending) => <JoinApprovalRow key={pending.join.machine.id} organizationSlug={organizationSlug} pending={pending} />)}
          </ul>
        </section>
      )}
    </div>
  );
}
