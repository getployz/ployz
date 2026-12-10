import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { RelativeTime } from "#/components/relative-time";
import { cn } from "#/lib/utils";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Spinner } from "#/components/ui/spinner";
import { useDeployApproval } from "#/modules/deploy-approval/approve-deploy";
import { keptAnswer } from "#/modules/deploy-approval/kept-answer";
import { destroyedLine } from "#/modules/deploy-approval/review";
import { ProposalChanges } from "#/modules/deploy-approval/proposal-changes";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Approval } from "#/modules/passkeys/browser-session";
import { askPasskey, problemOf } from "#/modules/passkeys/passkey-statement";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { signRemovalInOrganization } from "#/modules/machines/removal-approval";
import type { OperationId, Signed } from "@ployz/sdk";
import { asksPasskey, isCall, isDeploy, removedServer, rolledBack, type StepProgress, stepLosses, stepTitle } from "#/modules/proposals/proposal";
import { restoreSignedWithProposal } from "#/modules/volumes/restore";
import { decideApproved, proposalStatement, signProposal, type StatementAnswer, statementOperation } from "#/modules/proposals/proposal-statement";
import { denial, DenyReason, DenyWithReasonButton, DestroyedItem, DestroysList, ServerLine } from "./decision-parts";
import { decideProposal, landProposal, type ProposalView, proposalOptions, refetchProposals, stageRollback, unstageRollback } from "#/modules/proposals/proposals.queries";

const stepsWord = (count: number) => `${count} ${count === 1 ? "step" : "steps"}`;

/** The one call a proposal holds, which titles its card; null for a plan of steps. */
const onlyCall = (proposal: ProposalView) => {
  const [first] = proposal.steps;
  return proposal.steps.length === 1 && first !== undefined && isCall(first) ? first : null;
};

/** A card's title: `Deploy shop/production` for a Deploy, the call's own for one call, else `2 steps in shop/production`. */
const titleOf = (proposal: ProposalView) => {
  const call = onlyCall(proposal);
  if (call !== null) return stepTitle(call);
  const place = `${proposal.project}/${proposal.environment}`;
  return proposal.steps.some(isDeploy) ? `Deploy ${place}` : `${stepsWord(proposal.steps.length)} in ${place}`;
};

/** `listed` is a card among others on one surface, so its approve isn't the surface's one solid button. */
export function ProposalCard({ organizationSlug, id, seed, listed = false }: {
  organizationSlug: string;
  id: string;
  seed?: ProposalView;
  listed?: boolean;
}) {
  const { data: proposal } = useQuery({ ...proposalOptions(organizationSlug, id), initialData: seed });

  if (proposal === undefined || proposal === null) return null;
  switch (proposal.status) {
    case "draft": return null;
    case "presented": return <PendingProposal organizationSlug={organizationSlug} proposal={proposal} listed={listed} />;
    case "approved":
    case "denied": return <DecidedProposal proposal={proposal} />;
  }
}

const PROGRESS = {
  accepted: "Starting", running: "Running", done: "Done", failed: "Failed", unknown: "Unclear", waiting: "Waiting", not_run: "Not run", started: "Started",
} as const satisfies Record<StepProgress, string>;

/** A decided plan and how far it got: each step's state, with why where one failed. */
function DecidedProposal({ proposal }: { proposal: ProposalView }) {
  const approved = proposal.status === "approved";
  const outcome = approved ? "Approved" : proposal.withdrawn ? "Withdrawn" : "Denied";
  return (
    <Card size="sm" aria-label={`${titleOf(proposal)} ${outcome.toLowerCase()}`}>
      <CardHeader className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col gap-0.5">
          <CardTitle>{titleOf(proposal)}</CardTitle>
          <CardDescription className="truncate">
            {proposal.asker && <>Asked by {proposal.asker}{proposal.connection !== null && <> from {proposal.connection}</>} · </>}<RelativeTime date={new Date(proposal.created_at)} />
          </CardDescription>
        </div>
        <Badge variant={approved ? "secondary" : "outline"}>{outcome}</Badge>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <ol aria-label="Steps" className="flex flex-col gap-1.5 text-xs">
          {proposal.steps.map((step, index) => {
            const run = proposal.progress[index];
            const state = approved && run !== undefined ? run.state : null;
            return (
              <li key={index} className="flex gap-2">
                <span className="w-4 shrink-0 text-right tabular-nums text-muted-foreground">{index + 1}.</span>
                <span className="flex min-w-0 flex-col">
                  <span>{stepTitle(step)}</span>
                  {state !== null && (
                    <span className={cn("inline-flex items-center gap-1", state === "failed" || state === "unknown" ? "text-destructive" : "text-muted-foreground")}>
                      {state === "running" ? <Spinner className="size-3" /> : null}
                      {PROGRESS[state]}{run?.reason && (state === "failed" || state === "unknown") ? `: ${run.reason}` : ""}
                    </span>
                  )}
                </span>
              </li>
            );
          })}
        </ol>
        {!approved && proposal.reason && <p className="text-xs text-muted-foreground">{proposal.reason}</p>}
      </CardContent>
    </Card>
  );
}

type Approve = Extract<Parameters<typeof decideProposal>[2], { approve: unknown }>["approve"];

type Carried =
  | { readonly as: "statement"; readonly approval: Approval<StatementAnswer> }
  | { readonly as: "copy" | "removal"; readonly approval: Approval<Signed> };

function PendingProposal({ organizationSlug, proposal, listed }: { organizationSlug: string; proposal: ProposalView; listed: boolean }) {
  const queryClient = useQueryClient();
  const [reason, setReason] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [clicked, setClicked] = useState<"approve" | "deny" | null>(null);
  const [refused, setRefused] = useState<Problem | null>(null);
  const [approvals] = useState(() => keptAnswer<Carried>());
  const owner = useSessionOwner(organizationSlug);
  const [unanswered, setUnanswered] = useState(false);
  const call = onlyCall(proposal);
  const [first] = proposal.steps;
  const deploy = first !== undefined && isDeploy(first) ? first : null;
  const deploying = useDeployApproval(organizationSlug, deploy === null ? null : proposal, false);
  const losses = [
    ...proposal.steps.flatMap((step, index) => stepLosses(step).map((loss, at) => ({ key: `${index}-${at}`, ...loss }))),
    ...(deploying.review?.effects ?? []).map((effect) => ({ key: `deploy:${effect.kind}:${effect.path}`, ...destroyedLine(effect) })),
  ];
  const destroys = losses.length > 0;
  const deployBusy = deploying.busy !== null && deploying.busy !== "denying";

  const land = (answer: Awaited<ReturnType<typeof decideProposal>>) => {
    setSending(false);
    if (answer.ok) return landProposal(queryClient, organizationSlug, proposal.id, answer.decided);
    setRefused(answer);
    return refetchProposals(queryClient, organizationSlug);
  };
  const begin = (which: "approve" | "deny") => {
    if (sending) return false;
    setSending(true);
    setClicked(which);
    setRefused(null);
    return true;
  };
  const approve = async () => {
    if (!begin("approve")) return;
    if (!asksPasskey(proposal.steps)) {
      const seen = await statementOperation(await proposalStatement(proposal));
      return land(await decideProposal(organizationSlug, proposal.id, { approve: { seen } }));
    }
    const removes = removedServer(proposal.steps);
    const restore = rolledBack(proposal.steps) === null ? null
      : await stageRollback(organizationSlug, proposal.id).catch(() => ({ ok: false as const, message: "Couldn't read this rollback. Try again." }));
    if (restore !== null && !restore.ok) {
      setSending(false);
      return setRefused({ message: restore.message });
    }
    const signed = await askPasskey(async (): Promise<Carried> => {
      const statement = await proposalStatement(proposal);
      return approvals.of(statement, async () => {
        if (restore !== null) {
          // SAFETY: an OperationId is 32 lowercase hex digits, which a statement's operation is.
          const operation = await statementOperation(statement) as OperationId;
          return { as: "copy", approval: await restoreSignedWithProposal(queryClient, organizationSlug, owner, restore.terms, operation) };
        }
        const removal = removes === null ? null
          : await signRemovalInOrganization(queryClient, organizationSlug, removes, owner, await statementOperation(statement));
        return removal === null
          ? { as: "statement", approval: await signProposal(queryClient, organizationSlug, owner, proposal) }
          : { as: "removal", approval: removal };
      });
    });
    if (!signed.ok) {
      if (restore !== null) await unstageRollback(organizationSlug, proposal.id, restore.terms.into).catch(() => undefined);
      setSending(false);
      return setRefused(signed.problem);
    }
    const decide = (approve: Approve) => decideProposal(organizationSlug, proposal.id, { approve });
    const carried = signed.value;
    const answer = await (carried.as === "statement"
      ? decideApproved(carried.approval, decide)
      : decideApproved(carried.approval, (bundle) => decide(carried.as === "copy" ? { copy: bundle } : { removal: bundle })))
      .catch((error) => ({ ok: false as const, ...problemOf(error, () => "Couldn't approve this. Try again.") }));
    const lost = !answer.ok && "unanswered" in answer && answer.unanswered === true;
    if (!answer.ok && !lost) approvals.drop();
    setUnanswered(lost);
    return land(answer);
  };
  const deny = async () => begin("deny") && land(await decideProposal(organizationSlug, proposal.id, denial(reason)));

  return (
    <Card state={destroys ? "destructive" : undefined} size="sm" aria-label={`${titleOf(proposal)} need approval`}>
      <CardHeader className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 flex-col gap-0.5">
          <CardTitle>{titleOf(proposal)}</CardTitle>
          <CardDescription className="truncate">
            {proposal.asker && <>Asked by {proposal.asker}{proposal.connection !== null && <> from {proposal.connection}</>} · </>}<RelativeTime date={new Date(proposal.created_at)} />
          </CardDescription>
        </div>
        <Badge variant={destroys ? "destructive" : "secondary"}>Proposal</Badge>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {call === null ? (
          <ol aria-label="Steps" className="flex flex-col gap-1.5 text-xs">
            {proposal.steps.map((step, index) => (
              <li key={index} className="flex gap-2">
                <span className="w-4 shrink-0 text-right tabular-nums text-muted-foreground">{index + 1}.</span>
                <span className="flex min-w-0 flex-col">
                  <span>{stepTitle(step)}</span>
                  {!isDeploy(step) && !isCall(step) && <ServerLine namespace={step.namespace} runtime={step.runtime} />}
                </span>
              </li>
            ))}
          </ol>
        ) : proposal.project !== null && (
          <p className="text-xs text-muted-foreground">In {proposal.project}/{proposal.environment}</p>
        )}
        {deploy !== null && <ProposalChanges organizationSlug={organizationSlug} id={proposal.id} command={deploy.deploy.command} />}
        {destroys && (
          <DestroysList label="Destroys">
            {losses.map((loss) => <DestroyedItem key={loss.key}>{loss.verb} <b>{loss.name}</b>{loss.after}</DestroyedItem>)}
          </DestroysList>
        )}
        {reason !== null && (
          <DenyReason value={reason} onChange={setReason} />
        )}
        {refused && <ProblemAlert problem={refused} organizationSlug={organizationSlug} from="approval" />}
        {deploying.problem && <ProblemAlert problem={deploying.problem} organizationSlug={organizationSlug} from="approval" />}
      </CardContent>
      <CardFooter className="flex-wrap gap-1.5">
        {deploy !== null ? (
          <Button size="sm" variant={listed ? "outline" : "default"} disabled={sending || deployBusy} onClick={() => void deploying.approve()}>
            {deployBusy ? <Spinner data-icon="inline-start" /> : null}
            {deploying.busy === "sending" ? "Deploying…" : deploying.retrying ? "Try again" : "Deploy"}
          </Button>
        ) : (
          <Button size="sm" variant={destroys ? "destructive" : listed ? "outline" : "default"} disabled={sending} onClick={() => void approve()}>
            {sending && clicked === "approve" ? <Spinner data-icon="inline-start" /> : null}
            {unanswered ? "Try again" : call === null ? "Approve all" : "Approve"}
          </Button>
        )}
        <Button size="sm" variant="outline" disabled={sending || deployBusy} onClick={() => void deny()}>
          {sending && clicked === "deny" ? <Spinner data-icon="inline-start" /> : null}
          Deny
        </Button>
        {reason === null && <DenyWithReasonButton onClick={() => setReason("")} />}
      </CardFooter>
      {deploying.dialog}
    </Card>
  );
}
