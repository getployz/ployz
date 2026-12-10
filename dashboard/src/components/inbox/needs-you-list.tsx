import { Link } from "@tanstack/react-router";
import { ProposalCard } from "#/components/agent-sidebar/proposal-card";
import { RelativeTime } from "#/components/relative-time";
import { Item, ItemContent, ItemDescription, ItemTitle } from "#/components/ui/item";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { plural } from "#/lib/plural";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { JoinApprovalRow } from "#/modules/machines/add-server/join-approval";
import { type NeedsYou, needsYouCount, type WaitingDeploy } from "./needs-you";

export default function NeedsYouList({ organizationSlug, needs }: { organizationSlug: string; needs: NeedsYou }) {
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
      {needs.deploys.map((waiting) => <WaitingDeployRow key={`${waiting.project}/${waiting.environment}`} organizationSlug={organizationSlug} waiting={waiting} />)}
      {needs.proposals.map((proposal) => <ProposalCard key={proposal.id} organizationSlug={organizationSlug} id={proposal.id} seed={proposal} listed />)}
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

function WaitingDeployRow({ organizationSlug, waiting }: { organizationSlug: string; waiting: WaitingDeploy }) {
  return (
    <Item variant="outline" render={<Link to={ENVIRONMENT_INDEX_ROUTE_TO} params={{ organizationSlug, projectSlug: waiting.project, environmentSlug: waiting.environment }} search={{ details: true }} />}>
      <ItemContent className="min-w-0">
        <ItemTitle>Deploy {plural(waiting.count, "change")}</ItemTitle>
        <ItemDescription>{waiting.project}/{waiting.environment} · {waiting.client} · <RelativeTime date={new Date(waiting.askedAt)} /></ItemDescription>
      </ItemContent>
    </Item>
  );
}
