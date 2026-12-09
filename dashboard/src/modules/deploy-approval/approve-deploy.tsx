import type { DestructiveKind, PasskeyAssertion, PostedVersion, SavedRule } from "@ployz/sdk";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { type QueryClient, useQuery, useQueryClient } from "@tanstack/react-query";
import { DestroyedItem, DestroysList } from "#/components/agent-sidebar/decision-parts";
import { ProposalCard } from "#/components/agent-sidebar/proposal-card";
import { DeletionDialog } from "#/components/deletion-dialog";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import type { DeletionItem } from "#/modules/config-store/deletion";
import { ProblemAlert, SecurityHint } from "#/modules/passkeys/passkey-problem";
import { askPasskey } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { fillDeployServerFn } from "#/modules/proposals/proposals.functions";
import { DEPLOY_MOVED, isDeploy } from "#/modules/proposals/proposal";
import { proposalStatement, signProposal, statementOperation } from "#/modules/proposals/proposal-statement";
import { destroyedLine, droppedLine, prunes, type StoreReview } from "#/modules/deploy-approval/review";
import { useMinute } from "#/hooks/use-minute";
import { lossMoment } from "#/utils/relative-time";
import { decideProposal, landProposal, proposalOptions, type ProposalView } from "#/modules/proposals/proposals.queries";
import { type Sealer, useSealing } from "#/modules/sealing/use-sealing";
import { prepareDeployTapServerFn } from "./deploy-tap.functions";
import { pickedAt, type PlannedPick, type Prepared, prepareDeploy, type SignedPick, signVersions } from "./deploy-tap";
import { ChangeList } from "./change-summary";
import { warnHeld } from "./deploy-sheet";
import { fillPending } from "./fill-pending";
import { RuleSummaryList, ruleApproves, ruleSource } from "./rule-summary";
import { ownerLookup, withdrawnFrom } from "./source-step";

type Approval = { passkey?: PasskeyAssertion; versions?: PostedVersion[]; rule?: SavedRule; selected?: SignedPick[] };

type Page =
  | { readonly kind: "reading" }
  | { readonly kind: "ready"; readonly prepared: Extract<Prepared, { kind: "admit" | "ask" }>; readonly picks: readonly PlannedPick[] }
  /** `deniable`: the proposal still waits, and the person may deny it. */
  | ({ readonly kind: "stopped"; readonly deniable: boolean } & Problem);

type Waiting = { readonly id: string; readonly steps: ProposalView["steps"]; readonly command: Extract<ProposalView["steps"][number], { deploy: unknown }>["deploy"]["command"] };

const waitingDeploy = (proposal: ProposalView | null | undefined): Waiting | null => {
  const step = proposal?.steps[0];
  return proposal?.status === "presented" && step !== undefined && isDeploy(step) ? { id: proposal.id, steps: proposal.steps, command: step.deploy.command } : null;
};

/**
 * Plans `waiting` again as it is now with this person's own passkeys. A copied password with no value yet is made
 * here first, then the proposal is read again and planned. A plan that moved since it was asked for is denied, so the
 * one who asked asks again.
 */
async function planDeploy(organizationSlug: string, queryClient: QueryClient, sealer: () => Promise<Sealer>, waiting: Waiting): Promise<Page | null> {
  const { id, steps, command } = waiting;
  const planned = await prepareDeployTapServerFn({
    data: { organizationSlug, environment: command.environment, services: [...command.services ?? []], rule: true, ...pickedAt(command) },
  });
  // Each Pending value is made and sealed here, and lands only on the revision this Deploy was asked at. Cloud binds
  // the filled Deploy to the Store's review then, so the proposal is read again and that is planned.
  const filled = await fillPending(command, planned, sealer, async (changes) => {
    const made = await fillDeployServerFn({ data: { organizationSlug, id, version: command.version ?? null, changes } });
    if (!made.ok) throw new Error(made.message);
    return made.revision;
  });
  if (filled !== null) {
    await queryClient.invalidateQueries({ queryKey: proposalOptions(organizationSlug, id).queryKey });
    return null;
  }
  const operation = await statementOperation(await proposalStatement({ id, steps }));
  const prepared = await prepareDeploy(command, async () => planned, ownerLookup(queryClient, organizationSlug), Date.now(), operation);
  if (prepared.kind === "stale") {
    await decideProposal(organizationSlug, id, { reject: { reason: DEPLOY_MOVED } });
    return { kind: "stopped", message: DEPLOY_MOVED, deniable: false };
  }
  if (prepared.kind === "refused") return { ...prepared, kind: "stopped", deniable: true };
  return { kind: "ready", prepared, picks: planned.kind === "plan" ? planned.plan.picks ?? [] : [] };
}

const stopped = <T,>(error: T): Page =>
  ({ kind: "stopped", deniable: true, message: error instanceof Error && error.message ? error.message : "Couldn't plan this deploy. Try again." });

const lostKind = (kind: DestructiveKind) =>
  kind === "removes_service" ? "service" as const : kind === "deletes_volume" || kind === "restores_volume" ? "volume" as const : null;

/** What a Deploy deletes for good, which its approver types the Environment's name to confirm. */
const lossItems = (review: StoreReview | undefined): DeletionItem[] => (review?.effects ?? []).flatMap((effect) => {
  const kind = lostKind(effect.kind);
  return kind === null || effect.name === undefined ? [] : [{ kind, name: effect.name, detail: destroyedLine(effect).verb }];
});

/**
 * One proposal's Deploy, approved by one press: it plans (ahead with `eager`, else on the press), signs with this
 * person's passkey, and approves. A tap that signs versions binds the proposal's statement as their bundle's operation,
 * so Cloud checks the same answer; a Deploy with nothing for Servers to check signs the statement itself. A Deploy that
 * deletes data asks to type where only after it is signed, and approves with that same answer.
 */
export function useDeployApproval(organizationSlug: string, proposal: ProposalView | null | undefined, eager: boolean) {
  const queryClient = useQueryClient();
  const sealer = useRef(useSealing(organizationSlug).sealer);
  const [page, setPage] = useState<Page>({ kind: "reading" });
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState<"planning" | "passkey" | "sending" | "denying" | null>(null);
  const [round, setRound] = useState(0);
  const [kept, setKept] = useState<{ readonly prepared: Prepared; readonly approval: Approval } | null>(null);
  const [losing, setLosing] = useState<{ readonly approval: Approval; readonly prepared: Prepared } | null>(null);
  const waiting = waitingDeploy(proposal);
  const command = waiting?.command ?? null;
  const steps = waiting?.steps ?? null;
  const step = proposal?.steps[0];
  const review = step !== undefined && isDeploy(step) ? step.deploy.review?.review : undefined;
  const losses = lossItems(review);
  const id = proposal?.id ?? null;

  useEffect(() => {
    if (!eager || command === null || steps === null || id === null) return;
    let live = true;
    planDeploy(organizationSlug, queryClient, sealer.current, { id, steps, command })
      .then((planned) => { if (live && planned !== null) setPage(planned); }, (error) => { if (live) setPage(stopped(error)); });
    return () => { live = false; };
  }, [eager, organizationSlug, id, command, steps, queryClient, round]);

  const deny = async () => {
    if (id === null) return;
    setBusy("denying");
    const answer = await decideProposal(organizationSlug, id, { reject: {} }).finally(() => setBusy(null));
    if (answer.ok) return await landProposal(queryClient, organizationSlug, id, answer.decided);
    setProblem(answer);
  };

  async function send(prepared: Prepared, approval: Approval) {
    if (id === null) return;
    setBusy("sending");
    try {
      const decided = await decideProposal(organizationSlug, id, { approve: approval });
      if (decided.ok) {
        warnHeld(prepared.kind === "admit" ? prepared.held : prepared.kind === "ask" ? prepared.ask.held : null);
        return await landProposal(queryClient, organizationSlug, id, decided.decided);
      }
      if (decided.unanswered === true) {
        setKept({ prepared, approval });
        return setProblem({ message: "Couldn't reach Ployz Cloud. Try again." });
      }
      setProblem(decided);
      setPage({ kind: "reading" });
      setRound((current) => current + 1);
    } finally {
      setBusy(null);
    }
  }

  const approve = async () => {
    if (proposal === null || proposal === undefined || waiting === null) return;
    setProblem(null);
    let current = page;
    if (current.kind !== "ready") {
      setBusy("planning");
      const planned = await planDeploy(organizationSlug, queryClient, sealer.current, waiting).then(async (first) => {
        if (first !== null) return first;
        const filled = waitingDeploy(await queryClient.fetchQuery(proposalOptions(organizationSlug, waiting.id)));
        return filled === null ? null : await planDeploy(organizationSlug, queryClient, sealer.current, filled);
      }).catch(stopped);
      setBusy(null);
      if (planned === null) return setProblem({ message: "Couldn't plan this deploy. Try again." });
      setPage(planned);
      if (planned.kind === "stopped") return setProblem(planned);
      if (planned.kind !== "ready") return;
      current = planned;
    }
    const { prepared } = current;
    let approval = kept?.prepared === prepared ? kept.approval : null;
    if (approval === null) {
      setBusy("passkey");
      const answer = await askPasskey<Approval>(() => prepared.kind === "ask" ? signVersions(prepared.ask) : signProposal(proposal));
      setBusy(null);
      if (!answer.ok) return setProblem(answer.problem);
      approval = answer.value;
    }
    if (losses.length > 0) return setLosing({ approval, prepared });
    await send(prepared, approval);
  };

  const place = `${proposal?.project ?? ""}/${proposal?.environment ?? ""}`;
  const dialog = (
    <DeletionDialog
      open={losing !== null}
      onOpenChange={(open) => { if (!open) setLosing(null); }}
      title="Deletes data"
      place={place}
      sentence={() => `This deploy deletes data in ${place}.`}
      confirmLabel="Deploy"
      items={losses}
      callbacks={{
        load: () => Promise.resolve({ items: losses, evidence: null }),
        confirm: async () => {
          if (losing === null) return;
          await send(losing.prepared, losing.approval);
          setLosing(null);
        },
      }}
    />
  );

  return { page, problem, busy, approve, deny, retrying: kept !== null && page.kind === "ready" && kept.prepared === page.prepared, dialog, review };
}

/**
 * The page a link opens: one proposal's Deploy, planned again as it is now, with what it destroys, what the passkey
 * signs and the automatic deploy rule included when a Service builds from source and no rule covers it. One press
 * signs and approves it.
 */
export function ApproveDeploy({ organizationSlug, id }: { organizationSlug: string; id: string }) {
  const { data: proposal, isPending } = useQuery(proposalOptions(organizationSlug, id));
  const { page, problem, busy, approve, deny, retrying, dialog, review } = useDeployApproval(organizationSlug, proposal, true);
  const command = waitingDeploy(proposal)?.command ?? null;

  if (isPending) return <Skeleton className="h-40 w-full" />;
  if (proposal === null || proposal === undefined) return <Note title="Nothing to approve here" body="This link doesn't name anything waiting in this organization." />;
  // A stop or restart, or a decided proposal: its card approves or shows it.
  if (command === null) return <ProposalCard organizationSlug={organizationSlug} id={id} seed={proposal} />;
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
  const places = command.services?.length ? command.services.join(", ") : "every service";
  const summary = prepared.kind === "ask" ? prepared.ask.draft?.source?.summary : undefined;
  const stops = prepared.kind === "ask" && prepared.ask.draft !== null ? withdrawnFrom(prepared.ask.draft) : [];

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
          {busy === "sending" ? "Deploying…" : retrying ? "Try again" : "Deploy"}
        </Button>
        <Button variant="outline" disabled={busy !== null} onClick={() => void deny()}>Deny</Button>
      </CardFooter>
      {dialog}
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
