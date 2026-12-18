/** @data-source remote: proposals waiting on a human (polled every 30s in the always-mounted Inbox), and each open proposal card (polled every 2s while waiting or running): an agent can present, another tab decide, and each step end at any moment */
import { queryOptions } from "@tanstack/react-query";
import { decidable, DECIDABLE_POLL_MS } from "#/modules/proposals/decidable";
import {
  decideProposalServerFn,
  getProposalServerFn,
  listPendingProposalsServerFn,
  stageRollbackServerFn,
  unstageRollbackServerFn,
} from "#/modules/proposals/proposals.functions";

export type ProposalView = NonNullable<Awaited<ReturnType<typeof getProposalServerFn>>>;

/** A proposal that can still change: waiting on a person, or approved with a step yet to end. */
const moving = (proposal: ProposalView | null | undefined) =>
  proposal?.status === "presented"
  || (proposal?.status === "approved" && proposal.progress.some((step) => step.state === "waiting" || step.state === "accepted" || step.state === "running"));

const proposals = decidable({
  root: "proposals",
  decide: (organizationSlug: string, id: string, decision: Parameters<typeof decideProposalServerFn>[0]["data"]["decision"]) =>
    decideProposalServerFn({ data: { organizationSlug, id, decision } }),
  unwrap: (answer) => answer.ok ? { ok: true, decided: answer.proposal } : answer,
});

const PENDING_PROPOSALS_STALE_MS = 15_000;
const PENDING_PROPOSALS_POLL_MS = 30_000;

export function pendingProposalsOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: proposals.pendingKey(organizationSlug),
    queryFn: () => listPendingProposalsServerFn({ data: { organizationSlug } }),
    staleTime: PENDING_PROPOSALS_STALE_MS,
    refetchInterval: PENDING_PROPOSALS_POLL_MS,
  });
}

/** One proposal as Cloud holds it now; polled while it waits or runs, since the answer and each step's end come from anywhere. */
export function proposalOptions(organizationSlug: string, id: string) {
  return queryOptions({
    queryKey: proposals.rowKey(organizationSlug, id),
    queryFn: () => getProposalServerFn({ data: { organizationSlug, id } }),
    staleTime: 0,
    refetchInterval: (query) => moving(query.state.data) ? DECIDABLE_POLL_MS : false,
  });
}

/** Approve every step, or deny with a reason. */
export const decideProposal = proposals.decide;

export const stageRollback = (organizationSlug: string, id: string) => stageRollbackServerFn({ data: { organizationSlug, id } });

export const unstageRollback = (organizationSlug: string, id: string, into: string) => unstageRollbackServerFn({ data: { organizationSlug, id, into } });

export const landProposal = proposals.land;

export const refetchProposals = proposals.refetch;
