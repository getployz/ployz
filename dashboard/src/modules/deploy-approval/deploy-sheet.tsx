import { type ReactNode, useRef, useState } from "react";
import { toast } from "sonner";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { Spinner } from "#/components/ui/spinner";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "#/components/ui/alert-dialog";
import { listNames } from "#/lib/plural";
import { StoreRefused } from "#/lib/refusal";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { answeredInSession, dropSession, type SessionOwner, sessionOver, warmCloudClock } from "#/modules/passkeys/browser-session";
import { ProblemAlert, useProblemToast } from "#/modules/passkeys/passkey-problem";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";
import { type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { useSealing } from "#/modules/sealing/use-sealing";
import { deployPlanAhead, readDeployPlan } from "./deploy-plan.queries";
import { fillPending } from "./fill-pending";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { type Answer, type Answered, type Ask, deployWith, type DeploySteps, type Held, prepareDeploy, reviewed, signVersions, withAnswer } from "./deploy-tap";
import { ChangeList } from "./change-summary";
import { RuleSummaryList, ruleApproves, ruleSource } from "./rule-summary";
import { ownerLookup, withdrawnFrom } from "./source-step";

/** A Deploy that was not sent: refused before any prompt, stale, or cancelled. Whoever said why already showed it. */
class DeployNotSent extends Error {}

/**
 * The sheet: what it asks, the caller's own Deploy and refusals, how the caller hears back (null once admitted), and
 * what the passkey already signed for this ask, which a resend after Cloud didn't answer reuses.
 */
type Open = {
  ask: Ask; handles: readonly string[]; settle: (failed: Error | null) => void;
  problem: Problem | null; stuck?: "replan" | "cancel"; answer?: Answer;
};

/** Tells the person their Deploy went without the automatic deploy rule, and why. */
export function warnHeld(held: Held | null) {
  if (held === null) return;
  toast.warning(held.unchecked ? "Deployed. Pushes may wait for approval." : "Deployed. Pushes wait for approval.", { description: held.reason });
}

/**
 * Admits a person's Deploy from this tab. When its Servers run a Service only signed, the sheet shows what the person's
 * passkey signs and one tap admits it. When the Store asks the caller to confirm a Volume loss, the caller's accepted
 * retry of the same plan takes the same answer with no second tap. `drop` forgets that answer when the caller cancels.
 */
export function useDeployTap(organizationSlug: string) {
  const writer = useStoreWriter(organizationSlug);
  const owner = useSessionOwner(organizationSlug);
  const scope = useCollectionScope();
  const ownerOf = ownerLookup(scope.queryClient, organizationSlug);
  const [open, setOpen] = useState<Open | null>(null);
  const [busy, setBusy] = useState<"passkey" | "planning" | "deploying" | null>(null);
  const [preparing, setPreparing] = useState(false);
  // The answer the caller's pending Volume-loss confirm holds, used once by its retry.
  const pending = useRef<Answered | null>(null);
  const toastProblem = useProblemToast(organizationSlug, "deploy");

  const sealing = useSealing(organizationSlug);
  const read = (command: AdmitDeploy) => readDeployPlan(organizationSlug, command);
  /** The plan, once this browser fills each Pending value the Store names: `ahead` takes the one read before the press. */
  const prepare = async (command: AdmitDeploy, ahead = false) => {
    const early = ahead ? await deployPlanAhead(scope, organizationSlug, command) : null;
    const planned = early ?? await read(command);
    const filled = await fillPending(command, planned, sealing.sealer, async (changes) => {
      const written = await writer.edit({ environment: command.environment, changes });
      return written.written === "edited" ? written.environment.revision : null;
    });
    const prepared = filled === null ? await prepareDeploy(command, async () => planned, ownerOf) : await prepareDeploy(filled, read, ownerOf);
    return reviewed(prepared, planned);
  };

  async function stale(command: AdmitDeploy) {
    toast.error("Your changes moved since you looked. Check them, then deploy again.");
    await invalidateViews(scope.queryClient, organizationSlug, new Set([environmentKey(command.environment)]));
  }

  const steps: DeploySteps = {
    answered: pending,
    commit: (command, handles) => writer.commit(command, handles).then(() => undefined),
    prepare: async (command) => {
      setPreparing(true);
      try {
        return await prepare(command, true);
      } catch (error) {
        toast.error(error instanceof Error && error.message ? error.message : "Couldn't plan this deploy. Try again.");
        throw new DeployNotSent();
      } finally {
        setPreparing(false);
      }
    },
    ask: async (ask, handles) => {
      if (ask.inSession !== null) warmCloudClock();
      const failed = await new Promise<Error | null>((settle) => setOpen({ ask, handles, settle, problem: null }));
      if (failed !== null) throw failed;
    },
    stale: async (command) => {
      await stale(command);
      return new DeployNotSent();
    },
    refused: (problem) => {
      toastProblem(problem, " Nothing deployed.");
      return new DeployNotSent();
    },
    held: warnHeld,
  };

  const admit = (command: AdmitDeploy, handles: readonly string[] = []) => deployWith(steps, command, handles);

  function close(sheet: Open, failed: Error | null) {
    sheet.settle(failed);
    setOpen(null);
  }

  async function approve(current: Open, signer: SessionOwner | null): Promise<void> {
    let answer = current.answer;
    try {
      if (answer === undefined) {
        setBusy("passkey");
        try {
          answer = await signVersions(current.ask, signer, "direct");
        } catch (error) {
          return setOpen({ ...current, problem: passkeyDeclined(error).problem });
        }
      }
      setBusy("deploying");
      await writer.commit(withAnswer(current.ask.command, answer), [...current.handles, "conflict"]);
      close(current, null);
      warnHeld(current.ask.held);
    } catch (error) {
      // The caller asks its own question (a Volume-loss confirm), and its accepted retry reuses this answer.
      if (error instanceof StoreRefused && current.handles.includes(error.code)) {
        if (answer !== undefined) {
          pending.current = { plan: current.ask.plan, place: environmentKey(current.ask.command.environment), answer, held: current.ask.held };
        }
        return close(current, error);
      }
      const cluster = current.ask.inSession?.cluster;
      if (error instanceof StoreRefused && signer !== null && cluster !== undefined && sessionOver(error.message)
        && answeredInSession(answer?.versions[0]?.statement)) {
        await dropSession({ ...signer, cluster });
        return await approve({ ...current, answer: undefined }, null);
      }
      if (error instanceof StoreRefused) return await replan(current, refusalProblem(error));
      // The Store may have admitted it: a resend carries the same Deploy and versions, so it can't admit twice.
      setOpen({ ...current, answer, problem: { message: "Couldn't reach Ployz Cloud. Try again." } });
    } finally {
      setBusy(null);
    }
  }

  /**
   * After the Store refused `current`, the plan as it is now: its lines to sign again, the Deploy itself when it no
   * longer needs a passkey, or the review when it moved. An answer never moves to another plan.
   */
  async function replan(current: Open, refusal: Problem) {
    // The reviewed version, so a plan that moved since takes the review path, never a direct admit.
    const prepared = await prepare(current.ask.command).catch(() => null);
    if (prepared?.kind === "ask") {
      return setOpen({ ...current, ask: prepared.ask, answer: undefined, stuck: undefined, problem: current.stuck === "replan" ? null : refusal });
    }
    if (prepared?.kind === "stale") {
      await stale(current.ask.command);
      return close(current, new DeployNotSent());
    }
    if (prepared?.kind !== "admit") return setOpen({ ...current, problem: prepared ?? refusal, stuck: "replan" });
    // A Deploy asked to sign the rule never goes on without it unseen: the person reads why and cancels.
    if (current.ask.draft?.source !== undefined) {
      return setOpen({ ...current, problem: { ...refusal, message: `${refusal.message} Cancel, then deploy again.` }, stuck: "cancel" });
    }
    try {
      await writer.commit(prepared.command, current.handles);
      close(current, null);
      warnHeld(prepared.held);
    } catch (error) {
      close(current, error instanceof Error ? error : new DeployNotSent());
    }
  }

  async function again(current: Open) {
    setBusy("planning");
    try {
      await replan(current, current.problem ?? { message: "Couldn't plan this deploy. Try again." });
    } finally {
      setBusy(null);
    }
  }

  function drop() {
    pending.current = null;
  }

  const sheet = open === null ? null : (
    <DeployDialog
      ask={open.ask}
      problem={open.problem === null ? null : <ProblemAlert problem={open.problem} organizationSlug={organizationSlug} from="deploy" />}
      busy={busy !== null}
      stuck={open.stuck === "cancel"}
      action={busy === "deploying" ? "Deploying…" : open.answer !== undefined || open.stuck === "replan" ? "Try again" : "Deploy"}
      onApprove={() => void (open.stuck === "replan" ? again(open) : approve(open, owner))}
      onCancel={() => close(open, new DeployNotSent())}
    />
  );

  return { admit, drop, sheet, preparing };
}

export function DeployDialog({ ask, problem, busy, stuck, action, onApprove, onCancel }: {
  ask: Pick<Ask, "draft" | "names" | "namespace" | "services" | "picks" | "away">; problem: ReactNode; busy: boolean; stuck: boolean;
  action: string; onApprove: () => void; onCancel: () => void;
}) {
  const approveButton = useRef<HTMLButtonElement>(null);
  const summary = ask.draft?.source?.summary;
  const stops = ask.draft === null ? [] : withdrawnFrom(ask.draft);
  const deploys = ask.services.length === 0 ? "Deploys the commit you picked."
    : ask.services.length > 3 ? `${ask.services.length} services deploy.`
    : `${listNames([...ask.services])} ${ask.services.length === 1 ? "deploys" : "deploy"}.`;
  return (
    <AlertDialog open onOpenChange={(next) => { if (!next && !busy) onCancel(); }}>
      <AlertDialogContent className="flex max-h-[90dvh] flex-col sm:max-w-md" initialFocus={approveButton}>
        <AlertDialogHeader>
          <AlertDialogTitle>Deploy to {ask.namespace}</AlertDialogTitle>
          <AlertDialogDescription>
            {deploys}
            {summary === undefined ? null : ` ${ruleApproves(summary)}.`}
            {stops.length === 0 ? null : ` Takes services off ${stops.join(", ")}.`}
            {ask.away.length === 0 ? null : ` ${ask.away.join(", ")} ${ask.away.length === 1 ? "isn't" : "aren't"} answering and will check this deploy when back.`}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <ChangeList draft={ask.draft} names={ask.names} picks={ask.picks}
          rule={summary === undefined ? undefined : { label: ruleSource(summary), details: <RuleSummaryList summary={summary} /> }} />
        {problem}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
          <AlertDialogAction ref={approveButton} disabled={busy || stuck} onClick={onApprove}>
            {busy ? <Spinner data-icon="inline-start" /> : null}
            {action}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
