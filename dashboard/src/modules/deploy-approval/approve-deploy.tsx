import type { PasskeyAssertion, PostedVersion, SavedRule, Signed } from "@ployz/sdk";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { DestroyedItem, DestroysList } from "#/components/agent-sidebar/decision-parts";
import { ProposalCard } from "#/components/agent-sidebar/proposal-card";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { ProblemAlert, SecurityHint } from "#/modules/passkeys/passkey-problem";
import type { Approval } from "#/modules/passkeys/browser-session";
import { askPasskey, problemOf } from "#/modules/passkeys/passkey-statement";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { fillDeployServerFn } from "#/modules/proposals/proposals.functions";
import { DEPLOY_MOVED, isDeploy } from "#/modules/proposals/proposal";
import { decideApproved, proposalStatement, signProposal, statementOperation } from "#/modules/proposals/proposal-statement";
import { destroyedLine, droppedLine, prunes, type StoreReview } from "#/modules/deploy-approval/review";
import { useMinute } from "#/hooks/use-minute";
import { lossMoment } from "#/utils/relative-time";
import { decideProposal, landProposal, proposalOptions } from "#/modules/proposals/proposals.queries";
import { useSealing } from "#/modules/sealing/use-sealing";
import { prepareDeployTapServerFn } from "./deploy-tap.functions";
import { pickedAt, type PlannedPick, type Prepared, prepareDeploy, type SignedPick, signVersions } from "./deploy-tap";
import { ChangeList } from "./change-summary";
import { warnHeld } from "./deploy-sheet";
import { fillPending } from "./fill-pending";
import { RuleSummaryList, ruleApproves, ruleSource } from "./rule-summary";
import { ownerLookup, withdrawnFrom } from "./source-step";

type Approved = Approval<{ passkey?: PasskeyAssertion; session?: Signed; versions?: PostedVersion[]; rule?: SavedRule; selected?: SignedPick[] }>;

type Page =
  | { readonly kind: "reading" }
  | { readonly kind: "ready"; readonly prepared: Extract<Prepared, { kind: "admit" | "ask" }>; readonly picks: readonly PlannedPick[] }
  /** `deniable`: the proposal still waits, and the person may deny it. */
  | ({ readonly kind: "stopped"; readonly deniable: boolean } & Problem);

/**
 * The page a link opens: one proposal's Deploy, planned again as it is now with this person's own passkeys. A copied
 * password with no value yet is made here first, and the page reads the deploy again once it is. The person checks what
 * it destroys and what the passkey signs, the automatic deploy rule included when a Service builds from source and no
 * rule covers it, and taps once, which signs and approves it. A tap that signs versions binds the proposal's statement
 * as their bundle's operation, so Cloud checks the same answer; a Deploy with nothing for Servers to check signs the
 * statement itself. A plan that moved since it was asked for is denied, so the
 * one who asked asks again.
 */
export function ApproveDeploy({ organizationSlug, id }: { organizationSlug: string; id: string }) {
  const queryClient = useQueryClient();
  const { data: proposal, isPending } = useQuery(proposalOptions(organizationSlug, id));
  const sealer = useRef(useSealing(organizationSlug).sealer);
  const [page, setPage] = useState<Page>({ kind: "reading" });
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState<"passkey" | "sending" | "denying" | null>(null);
  const [round, setRound] = useState(0);
  const [kept, setKept] = useState<{ readonly prepared: Prepared; readonly approval: Approved } | null>(null);
  const owner = useSessionOwner(organizationSlug);
  const step = proposal?.steps[0];
  const waiting = proposal?.status === "presented" && step !== undefined && isDeploy(step);
  const command = waiting ? step.deploy.command : null;
  const steps = waiting ? proposal.steps : null;
  const review = waiting ? step.deploy.review?.review : undefined;

  useEffect(() => {
    if (command === null || steps === null) return;
    let live = true;
    const stop = (problem: Problem, deniable = true) => live && setPage({ ...problem, kind: "stopped", deniable });
    const plan = async () => {
      const planned = await prepareDeployTapServerFn({
        data: { organizationSlug, environment: command.environment, services: [...command.services ?? []], rule: true, ...pickedAt(command) },
      });
      // Each Pending value is made and sealed here, and lands only on the revision this Deploy was asked at. Cloud binds
      // the filled Deploy to the Store's review then, so the page reads the proposal again and plans that.
      const filled = await fillPending(command, planned, sealer.current, async (changes) => {
        const made = await fillDeployServerFn({ data: { organizationSlug, id, version: command.version ?? null, changes } });
        if (!made.ok) throw new Error(made.message);
        return made.revision;
      });
      if (filled !== null) {
        await queryClient.invalidateQueries({ queryKey: proposalOptions(organizationSlug, id).queryKey });
        return;
      }
      const operation = await statementOperation(await proposalStatement({ id, steps }));
      const prepared = await prepareDeploy(command, async () => planned, ownerLookup(queryClient, organizationSlug), Date.now(), operation);
      if (!live) return;
      if (prepared.kind === "stale") {
        await decideProposal(organizationSlug, id, { reject: { reason: DEPLOY_MOVED } });
        return stop({ message: DEPLOY_MOVED }, false);
      }
      if (prepared.kind === "refused") return stop(prepared);
      setPage({ kind: "ready", prepared, picks: planned.kind === "plan" ? planned.plan.picks ?? [] : [] });
    };
    plan().catch((error) => stop({ message: error instanceof Error && error.message ? error.message : "Couldn't plan this deploy. Try again." }));
    return () => { live = false; };
  }, [organizationSlug, id, command, steps, queryClient, round]);

  const deny = async () => {
    setBusy("denying");
    const answer = await decideProposal(organizationSlug, id, { reject: {} }).finally(() => setBusy(null));
    if (answer.ok) return await landProposal(queryClient, organizationSlug, id, answer.decided);
    setProblem(answer);
  };

  if (isPending) return <Skeleton className="h-40 w-full" />;
  if (proposal === null || proposal === undefined) return <Note title="Nothing to approve here" body="This link doesn't name anything waiting in this organization." />;
  // A stop or restart, or a decided proposal: its card approves or shows it.
  if (!waiting) return <ProposalCard organizationSlug={organizationSlug} id={id} seed={proposal} />;
  if (page.kind === "reading") return <Skeleton aria-label="Checking this deploy" className="h-40 w-full" />;
  if (page.kind === "stopped") {
    return (
      <Note title="Not approved" body={page.message}>
        {page.passkey === undefined ? null : <CardContent><SecurityHint passkey={page.passkey} organizationSlug={organizationSlug} from="approval" /></CardContent>}
        {page.deniable && (
          <CardFooter className="flex-col items-start gap-2">
            {problem !== null && <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="approval" />}
            <Button variant="outline" disabled={busy !== null} onClick={() => void deny()}>Deny</Button>
          </CardFooter>
        )}
      </Note>
    );
  }

  const { prepared, picks } = page;
  const destroys = review !== undefined && (review.effects.length > 0 || prunes(review));
  const places = command?.services?.length ? command.services.join(", ") : "every service";
  const summary = prepared.kind === "ask" ? prepared.ask.draft?.source?.summary : undefined;
  const stops = prepared.kind === "ask" && prepared.ask.draft !== null ? withdrawnFrom(prepared.ask.draft) : [];
  const answered = kept?.prepared === prepared ? kept.approval : null;
  const approve = async () => {
    setProblem(null);
    let approval = answered;
    if (approval === null) {
      setBusy("passkey");
      const answer = await askPasskey<Approved>(() => prepared.kind === "ask" ? signVersions(prepared.ask, owner) : signProposal(queryClient, organizationSlug, owner, proposal));
      if (!answer.ok) {
        setBusy(null);
        return setProblem(answer.problem);
      }
      approval = answer.value;
    }
    setBusy("sending");
    try {
      const decided = await decideApproved(approval, (approve) => decideProposal(organizationSlug, id, { approve }));
      if (decided.ok) {
        warnHeld(prepared.kind === "admit" ? prepared.held : prepared.ask.held);
        return await landProposal(queryClient, organizationSlug, id, decided.decided);
      }
      if (decided.unanswered === true) {
        setKept({ prepared, approval });
        return setProblem({ message: "Couldn't reach Ployz Cloud. Try again." });
      }
      setProblem(decided);
      setPage({ kind: "reading" });
      setRound((current) => current + 1);
    } catch (error) {
      setProblem(problemOf(error, () => "Couldn't approve this deploy. Try again."));
    } finally {
      setBusy(null);
    }
  };

  return (
    <Card aria-label="Approve this deploy">
      <CardHeader>
        <CardTitle>Deploy {places} to {proposal.project}/{proposal.environment}</CardTitle>
        <CardDescription>
          {proposal.asker ? `Asked by ${proposal.asker}${proposal.connection === null ? "" : ` from ${proposal.connection}`}.` : ""}
          {summary === undefined ? "" : ` ${ruleApproves(summary)}.`}
          {stops.length === 0 ? "" : ` Takes services off ${stops.join(", ")}.`}
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {review !== undefined && <ReviewDestroys review={review} />}
        {(prepared.kind === "ask" || picks.length > 0) && (
          <ChangeList draft={prepared.kind === "ask" ? prepared.ask.draft : null} names={prepared.kind === "ask" ? prepared.ask.names : new Map()} picks={picks}
            rule={summary === undefined ? undefined : { label: ruleSource(summary), details: <RuleSummaryList summary={summary} /> }} />
        )}
        {problem !== null && <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="approval" />}
      </CardContent>
      <CardFooter className="gap-2">
        <Button variant={destroys ? "destructive" : "default"} disabled={busy !== null} onClick={() => void approve()}>
          {busy === "passkey" || busy === "sending" ? <Spinner data-icon="inline-start" /> : null}
          {busy === "sending" ? "Deploying…" : answered === null ? "Deploy" : "Try again"}
        </Button>
        <Button variant="outline" disabled={busy !== null} onClick={() => void deny()}>Deny</Button>
      </CardFooter>
    </Card>
  );
}

function Note({ title, body, children }: { title: string; body: string; children?: ReactNode }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <CardDescription>{body}</CardDescription>
      </CardHeader>
      {children}
    </Card>
  );
}

/** What a Deploy destroys: each effect, then a pruning Deploy's removal of the rest. */
function ReviewDestroys({ review }: { review: StoreReview }) {
  const now = useMinute() ?? new Date();
  if (review.effects.length === 0 && !prunes(review)) return null;
  return (
    <DestroysList label="Destroys">
      {review.effects.map((effect) => {
        const line = destroyedLine(effect);
        return (
          <DestroyedItem key={`${effect.kind}:${effect.path}`}>
            {line.verb}{line.name !== null && <> <b>{line.name}</b></>}{line.after}
            {effect.lost_after !== undefined && (
              <span className="block">{`Changes after ${lossMoment(new Date(effect.lost_after.at * 1000), now)} are not in ${effect.lost_after.restored}`}</span>
            )}
          </DestroyedItem>
        );
      })}
      {prunes(review) && (
        <DestroyedItem>
          Also removes any other service running in this environment
          {droppedLine(review) !== null && <span className="block">{droppedLine(review)}</span>}
        </DestroyedItem>
      )}
    </DestroysList>
  );
}
