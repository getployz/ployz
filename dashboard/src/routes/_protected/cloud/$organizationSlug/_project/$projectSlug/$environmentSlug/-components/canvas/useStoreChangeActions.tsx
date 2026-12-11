import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ConfigCommand, DiscardTarget, EnvironmentRef, UploadedSource } from "@ployz/sdk";
import { dismissAsksServerFn } from "#/modules/deploy-asks/deploy-asks.functions";
import { environmentAsksOptions } from "#/modules/deploy-asks/deploy-asks.queries";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { DeletionDialog } from "#/components/deletion-dialog";
import { editFailedSince, reviewMoving, useStoreBusy, waitForPendingEdits, writeMark } from "#/modules/config-store/store-pending";
import { cachedDiffVersion } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { StoreRefused } from "#/lib/refusal";
import { useVolumeLossCheck, type VolumeLossCheck } from "#/modules/config-store/use-volume-loss-check";
import type { PlacementLoss } from "#/modules/volume-placement/volume-placement.review";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { admitDeploy } from "#/modules/config-store/admit-deploy";
import type { RiskLine } from "#/modules/deploy-approval/change-rows";
import { hasRisk } from "#/modules/deploy-approval/change-rows";
import { type Confirm, useDeployTap } from "#/modules/deploy-approval/deploy-sheet";
import { type Ask, namesReview } from "#/modules/deploy-approval/deploy-tap";
import { useSaveTap } from "#/modules/deploy-approval/save-sheet";
type Action = "deploy" | "publish";
type WaitingUpload = { id: string; upload: UploadedSource; services: string[]; message: string | null };
const NO_PLACEMENT_LOSS: PlacementLoss = { items: [], losesWrites: false, accept: [], version: (version) => version };
/** A Deploy's own words: what it ships (optional; the Store trims it). */
type Message = string | null;
/** Whether a Deploy keeps the Services the Environment runs but doesn't hold; by default it removes them. */
export type DeployChoice = { noPrune: boolean; approved?: boolean };
const PRUNES: DeployChoice = { noPrune: false };
/** What a Deploy or Save would delete, waiting on the user. */
type Loss = { action: Action; check: VolumeLossCheck; message: Message; choice: DeployChoice };
export type DeployReview = { ask: Ask | null; extra: readonly RiskLine[]; confirm: () => void; cancel: () => void };
/** How a Deploy or Save went: done, failed (the writer toasted why), asking first, or not sent while a field still stages. */
type Outcome = { status: "done" } | { status: "failed" } | { status: "asks"; loss: Loss } | { status: "staging" };

/**
 * The bottom bar's actions over the Config Store: Deploy, which removes the Services the Environment runs but doesn't
 * hold unless told to keep them, Save only (the Store's publish) and Discard,
 * each in the Environment's write queue after its pending edits, so the CLI and this tab share one queue of Deployments.
 *
 * When a Deploy or Save only would delete Volume data the Servers hold, the Store refuses with `confirmation_required`;
 * the user reads every Volume that goes, types where, and it runs again accepting exactly those. A Deploy whose staged
 * copy changes delete a copy or drop a restore's writes asks the same way before it goes, from `placementLoss` when this
 * tab has it, else from Cloud's refusal, which checks the copies again at admission. Any other refusal (Servers that
 * can't be checked, a newer version) is the writer's toast. An admitted Deploy opens its page.
 *
 * Pressing Deploy in a field with a dirty setting edit waits for the blur-triggered edit(s) to settle and then
 * deploys seamlessly against the updated review version (aborting without deploying if an edit fails or is refused).
 * Pressing Deploy while a non-edit structural command still saves, or pressing Save only while a draft still stages,
 * sends nothing until that write settles so the user reviews what they ship.
 */
export function useStoreChangeActions(organizationSlug: string, environment: EnvironmentRef,
  /** The version of the review the user sees: every action acts on exactly it, and a newer one is refused. */
  version: string, onAdmitted: (deploymentId: string) => void, placementLoss: PlacementLoss = NO_PLACEMENT_LOSS,
  removed: readonly string[] = [],
  waitingUpload: WaitingUpload | null = null) {
  const writer = useStoreWriter(organizationSlug);
  const tap = useDeployTap(organizationSlug);
  const saveTap = useSaveTap(organizationSlug);
  const { queryClient } = useCollectionScope();
  const lossOf = useVolumeLossCheck(organizationSlug);
  // What the user types to confirm: where the data goes from.
  const place = environmentKey(environment);
  const [loss, setLoss] = useState<Loss | null>(null);
  const [review, setReview] = useState<DeployReview | null>(null);
  // Settles the Save waiting on the dialog: true once it saves, false when the dialog closes first.
  const savePending = useRef<((saved: boolean) => void) | null>(null);
  const admitting = useStoreBusy(organizationSlug, environment).has("deploying") || tap.preparing;
  // The mark shows only after a render, so two clicks in one tick need this lock to admit one Deployment.
  const inFlight = useRef(false);
  const shown = version;
  const latestVersion = useRef(version);
  useLayoutEffect(() => {
    latestVersion.current = version;
  });
  // When the press began: the newest write then, and whether one moving the review was saving. A pointer press starts
  // before the field it leaves blurs, so Deploy distinguishes scalar edits (which it awaits) from structural writes.
  const gesture = useRef({ mark: Number.POSITIVE_INFINITY, saving: false, nonEditSaving: false });
  useEffect(() => {
    // A held key's repeats are the same press. A held Enter's repeat clicks are deliberate presses of their own.
    const mark = (event: Event) => {
      if (event instanceof KeyboardEvent && event.repeat) return;
      gesture.current = {
        mark: writeMark(queryClient),
        saving: reviewMoving(queryClient, organizationSlug, environment, Number.POSITIVE_INFINITY),
        nonEditSaving: reviewMoving(queryClient, organizationSlug, environment, Number.POSITIVE_INFINITY, { includeEdits: false }),
      };
    };
    document.addEventListener("pointerdown", mark, true);
    document.addEventListener("keydown", mark, true);
    return () => {
      document.removeEventListener("pointerdown", mark, true);
      document.removeEventListener("keydown", mark, true);
    };
  }, [queryClient, organizationSlug, environment]);

  /** Deploys or saves; resolves with how it went, holding what it would delete when the Store asks first. */
  const extra: RiskLine[] = [
    ...placementLoss.items.map((item): RiskLine => ({ key: `loss:${item.name}`, subject: item.name, label: "Deletes data", risk: "loss", detail: item.detail })),
    ...removed.map((name): RiskLine => ({ key: `removed:${name}`, subject: name, label: "Removed", risk: "loss" })),
  ];
  const confirm: Confirm = (ask) => {
    if (!hasRisk(ask?.draft ?? null, ask?.picks ?? [], extra)) return Promise.resolve(true);
    return new Promise((resolve) => {
      const cancel = () => {
        setReview(null);
        resolve(false);
      };
      setReview({ ask, extra, confirm: () => resolve(true), cancel });
    });
  };

  async function run(action: Action, { accept, version }: { accept: readonly string[]; version: string }, message: Message = null, choice = PRUNES,
    asks: Confirm | null = null): Promise<Outcome> {
    // Read now, not from the last render: the press that got here may have just staged the field it left.
    const { mark, saving, nonEditSaving } = gesture.current;
    // Each press is judged once: a later one with no pointer or key before it (assistive tech) starts from here.
    gesture.current = { mark: writeMark(queryClient), saving: false, nonEditSaving: false };
    let effectiveVersion = version;
    if (action === "deploy") {
      if (nonEditSaving || reviewMoving(queryClient, organizationSlug, environment, mark, { includeEdits: false })) {
        return { status: "staging" };
      }
      if (editFailedSince(queryClient, organizationSlug, environment, mark)) {
        return { status: "failed" };
      }
      const editsSettled = await waitForPendingEdits(queryClient, organizationSlug, environment);
      if (!editsSettled) return { status: "failed" };
      if (reviewMoving(queryClient, organizationSlug, environment, mark, { includeEdits: false })) {
        return { status: "staging" };
      }
      // Preserve explicit confirmation-evidence version when retrying volume-loss acceptance; otherwise
      // pick up the fresh diff version landed by the awaited edit(s).
      if (accept.length === 0) {
        effectiveVersion = cachedDiffVersion(queryClient, organizationSlug, environment) ?? latestVersion.current;
      }
    } else if (saving || reviewMoving(queryClient, organizationSlug, environment, mark)) {
      return { status: "staging" };
    }
    const carried = namesReview(shown, effectiveVersion) ? waitingUpload : null;
    const id = action === "deploy" && carried !== null ? carried.id : crypto.randomUUID();
    const command: ConfigCommand = action === "deploy"
      ? deployCommand(id, { accept, version: effectiveVersion }, message, choice, carried)
      : { command: "publish", environment, version: effectiveVersion, accept_volume_loss: [...accept], message: message?.trim() || null };
    try {
      if (command.command === "admit" && command.admit === "deploy") await tap.admit(command, ["confirmation_required"], asks);
      else if (command.command === "publish") await saveTap.save(command, ["confirmation_required"]);
      if (action === "deploy") onAdmitted(id);
      return { status: "done" };
    } catch (error) {
      const check = error instanceof StoreRefused ? lossOf(error) : null;
      // Anything else the writer toasted.
      return check ? { status: "asks", loss: { action, check, message, choice } } : { status: "failed" };
    }
  }

  function deployCommand(id: string, { accept, version }: { accept: readonly string[]; version: string }, message: Message, choice: DeployChoice, carried: WaitingUpload | null) {
    const command = admitDeploy(environment, id, { version, acceptVolumeLoss: accept, message: message?.trim() || carried?.message || null });
    if (choice.noPrune) command.no_prune = true;
    if (carried !== null && carried.id === id) {
      command.upload = carried.upload;
      if (carried.services.length > 0) command.upload_services = carried.services;
    }
    return command;
  }

  function ask(outcome: Outcome) {
    if (outcome.status === "asks") setLoss(outcome.loss);
    return outcome;
  }

  /** Save only: saves without deploying; resolves true once saved, false when refused, failed or cancelled. */
  async function save(message: Message): Promise<boolean> {
    const outcome = ask(await run("publish", { accept: [], version }, message));
    if (outcome.status !== "asks") return outcome.status === "done";
    // A later Save replaces the dialog's question: the earlier one did not save.
    settleSave(false);
    return new Promise((resolve) => { savePending.current = resolve; });
  }

  function settleSave(saved: boolean) {
    savePending.current?.(saved);
    savePending.current = null;
  }

  function deploy(message: Message, choice = PRUNES) {
    if (inFlight.current) return;
    inFlight.current = true;
    const asks = choice.approved === true ? null : confirm;
    const done = () => {
      inFlight.current = false;
      setReview(null);
    };
    if (placementLoss.items.length > 0) {
      const check = { items: placementLoss.items, evidence: { accept: placementLoss.accept, version: placementLoss.version(version) }, losesWrites: placementLoss.losesWrites };
      void tap.approve(deployCommand(waitingUpload?.id ?? crypto.randomUUID(), { accept: [], version }, message, choice, waitingUpload), asks)
        .then((signed) => { if (signed) setLoss({ action: "deploy", check, message, choice }); })
        .finally(done);
      return;
    }
    void run("deploy", { accept: [], version }, message, choice, asks).then(ask).finally(done);
  }

  function discard(path: string | null, target: DiscardTarget = "head") {
    return writer.commit({ command: "discard", environment, path, version, target });
  }

  function discardPaths(paths: readonly string[]) {
    return writer.commit({ command: "discard", environment, path: null, paths: [...paths], version });
  }

  function dismiss(environmentId: string, ids: readonly string[]) {
    return dismissAsksServerFn({ data: { organizationSlug, environmentId, ids: [...ids] } })
      .then(() => queryClient.invalidateQueries({ queryKey: environmentAsksOptions(organizationSlug, environmentId).queryKey }));
  }

  return {
    deploy,
    admitting,
    preparingDeploy: tap.preparing,
    signing: tap.signing,
    review,
    save,
    discard,
    discardPaths,
    dismiss,
    dialog: (<>
      {saveTap.sheet}
      <DeletionDialog
        open={loss !== null}
        onOpenChange={(open) => {
          if (open) return;
          setLoss(null);
          settleSave(false);
          tap.drop();
          saveTap.drop();
        }}
        title={loss?.action === "publish" ? "Next deploy deletes data" : loss?.check.losesWrites ? "Data loss" : "Deletes data"}
        place={place}
        sentence={loss?.action === "publish" ? () => "Saving keeps data for now. The next deploy deletes it, including one a Git push starts." : undefined}
        confirmLabel={loss?.action === "publish" ? "Save only" : "Deploy"}
        items={loss?.check.items}
        callbacks={{
          load: () => Promise.resolve(loss?.check ?? { items: [], evidence: { accept: [], version: "" }, losesWrites: false }),
          // Servers holding more by now: the Store asks again, and so does the dialog.
          confirm: async (evidence) => {
            if (!loss) return undefined;
            const outcome = await run(loss.action, evidence, loss.message, loss.choice);
            if (outcome.status === "asks") return outcome.loss.check;
            if (outcome.status === "done") settleSave(true);
            return undefined;
          },
        }}
      />
    </>),
  };
}
