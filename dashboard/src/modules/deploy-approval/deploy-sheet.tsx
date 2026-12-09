import { useRef, useState } from "react";
import { toast } from "sonner";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { isUnauthorized } from "#/lib/error-message";
import { StoreRefused } from "#/lib/refusal";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import { answeredInSession, dropSession, type SessionOwner, sessionOver, warmCloudClock } from "#/modules/passkeys/browser-session";
import { useProblemToast } from "#/modules/passkeys/passkey-problem";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";
import { refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { useSealing } from "#/modules/sealing/use-sealing";
import { freshPlanAheadOrNull, readDeployPlan } from "./deploy-plan.queries";
import { fillPending } from "./fill-pending";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import type { DeployPlan } from "./deploy-tap.server";
import { type Answered, type Ask, deployWith, type DeploySteps, type Held, type Prepared, prepareDeploy, reviewed, signVersions, withAnswer } from "./deploy-tap";
import { ownerLookup } from "./source-step";

/** A Deploy that was not sent: refused before any prompt, stale, or cancelled. Whoever said why already showed it. */
class DeployNotSent extends Error {}

const NOTHING_DEPLOYED = " Nothing deployed.";

/** Tells the person their Deploy went without the automatic deploy rule, and why. */
export function warnHeld(held: Held | null) {
  if (held === null) return;
  toast.warning(held.unchecked ? "Deployed. Pushes may wait for approval." : "Deployed. Pushes wait for approval.", { description: held.reason });
}

/**
 * Asked before a Deploy signs or goes, with what it signs (null when nothing): resolves false when the person cancels.
 * A caller whose press already was the approval passes none.
 */
export type Confirm = (ask: Ask | null) => Promise<boolean>;

/**
 * Admits a person's Deploy from this tab. When its Servers run a Service only signed, the press signs it straight away:
 * in the browser session when one is open, else with the browser's passkey sheet. When the Store asks the caller to
 * confirm a Volume loss, the caller's accepted retry of the same plan takes the same answer with no second tap. `drop`
 * forgets that answer when the caller cancels.
 */
export function useDeployTap(organizationSlug: string) {
  const writer = useStoreWriter(organizationSlug);
  const owner = useSessionOwner(organizationSlug);
  const scope = useCollectionScope();
  const ownerOf = ownerLookup(scope.queryClient, organizationSlug);
  const [preparing, setPreparing] = useState(false);
  const [signing, setSigning] = useState(false);
  // The answer the caller's pending Volume-loss confirm holds, used once by its retry.
  const pending = useRef<Answered | null>(null);
  const toastProblem = useProblemToast(organizationSlug, "deploy");

  const sealing = useSealing(organizationSlug);
  const read = (command: AdmitDeploy) => readDeployPlan(organizationSlug, command);
  const plan = async (command: AdmitDeploy, readAhead: DeployPlan | null = null) => {
    const planned = readAhead ?? await read(command);
    const filled = await fillPending(command, planned, sealing.sealer, async (changes) => {
      const written = await writer.edit({ environment: command.environment, changes });
      return written.written === "edited" ? written.environment.revision : null;
    });
    const prepared = filled === null ? await prepareDeploy(command, async () => planned, ownerOf) : await prepareDeploy(filled, read, ownerOf);
    return reviewed(prepared, planned);
  };

  async function prepare(command: AdmitDeploy, confirm: Confirm | null): Promise<Prepared> {
    setPreparing(true);
    let prepared: Prepared;
    try {
      prepared = await plan(command, await freshPlanAheadOrNull(scope, organizationSlug, command));
    } catch (error) {
      toast.error(error instanceof Error && error.message ? error.message : "Couldn't plan this deploy. Try again.");
      throw new DeployNotSent();
    } finally {
      setPreparing(false);
    }
    if (prepared.kind === "stale" || prepared.kind === "refused" || confirm === null) return prepared;
    if (!await confirm(prepared.kind === "ask" ? prepared.ask : null)) throw new DeployNotSent();
    return prepared;
  }

  function notSent<T>(error: T) {
    if (isUnauthorized(error)) return new DeployNotSent();
    if (error instanceof StoreRefused) toastProblem(refusalProblem(error), error.message.endsWith(NOTHING_DEPLOYED.trim()) ? "" : NOTHING_DEPLOYED);
    else toast.error("Couldn't reach Ployz Cloud. Try again.");
    return new DeployNotSent();
  }

  async function commit(command: AdmitDeploy, handles: readonly string[]) {
    const write = writer.commit(command, handles);
    showRefusalInline(write);
    try {
      await write;
    } catch (error) {
      if (error instanceof StoreRefused && handles.includes(error.code)) throw error;
      throw notSent(error);
    }
  }

  async function sign(ask: Ask, signer: SessionOwner | null) {
    if (ask.inSession !== null) warmCloudClock();
    setSigning(true);
    try {
      return await signVersions(ask, signer, "skipped");
    } catch (error) {
      toastProblem(passkeyDeclined(error).problem, NOTHING_DEPLOYED);
      throw new DeployNotSent();
    } finally {
      setSigning(false);
    }
  }

  async function send(ask: Ask, handles: readonly string[], signer: SessionOwner | null): Promise<void> {
    const answer = await sign(ask, signer);
    const answered: Answered = { plan: ask.plan, place: environmentKey(ask.command.environment), answer, held: ask.held };
    const write = writer.commit(withAnswer(ask.command, answer), handles);
    showRefusalInline(write);
    try {
      await write;
    } catch (error) {
      // The caller asks its own question (a Volume-loss confirm), and its accepted retry reuses this answer.
      if (error instanceof StoreRefused && handles.includes(error.code)) {
        pending.current = answered;
        throw error;
      }
      const cluster = ask.inSession?.cluster;
      if (error instanceof StoreRefused && signer !== null && cluster !== undefined && sessionOver(error.message)
        && answeredInSession(answer.versions[0]?.statement)) {
        await dropSession({ ...signer, cluster });
        return await send(ask, handles, null);
      }
      throw notSent(error);
    }
    warnHeld(ask.held);
  }

  const stepsFor = (confirm: Confirm | null): DeploySteps => ({
    answered: pending,
    commit,
    prepare: (command) => prepare(command, confirm),
    ask: (ask, handles) => send(ask, handles, owner),
    stale: async (command) => {
      toast.error("Your changes moved since you looked. Check them, then deploy again.");
      await invalidateViews(scope.queryClient, organizationSlug, new Set([environmentKey(command.environment)]));
      return new DeployNotSent();
    },
    refused: (problem) => {
      toastProblem(problem, NOTHING_DEPLOYED);
      return new DeployNotSent();
    },
    held: warnHeld,
  });

  /** Deploys `command`, first asking `confirm` when given; rejects when it wasn't sent, after saying why. */
  const admit = (command: AdmitDeploy, handles: readonly string[] = [], confirm: Confirm | null = null) =>
    deployWith(stepsFor(confirm), command, handles);

  /**
   * Plans and signs `command` without sending it, for a caller that asks one more question first: its retry of the
   * same plan carries the answer. Resolves false when it wasn't signed, after saying why.
   */
  async function approve(command: AdmitDeploy, confirm: Confirm | null = null): Promise<boolean> {
    try {
      const steps = stepsFor(confirm);
      const prepared = await steps.prepare(command);
      if (prepared.kind === "stale") throw await steps.stale(command);
      if (prepared.kind === "refused") throw steps.refused(prepared);
      if (prepared.kind === "ask") {
        const { ask } = prepared;
        pending.current = { plan: ask.plan, place: environmentKey(ask.command.environment), answer: await sign(ask, owner), held: ask.held };
      }
      return true;
    } catch {
      return false;
    }
  }

  function drop() {
    pending.current = null;
  }

  return { admit, approve, drop, preparing, signing };
}
