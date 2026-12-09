import { useRef, useState } from "react";
import type { SavedRule } from "@ployz/sdk";
import { toast } from "sonner";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "#/components/ui/alert-dialog";
import { Spinner } from "#/components/ui/spinner";
import { StoreRefused } from "#/lib/refusal";
import { useStoreWriter } from "#/modules/config-store/store-write";
import type { Approval } from "#/modules/passkeys/browser-session";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { ChangeList } from "./change-summary";
import { prepareSaveTapServerFn } from "./deploy-tap.functions";
import { RuleSummaryList, ruleApproves, ruleSource } from "./rule-summary";
import { ownerLookup } from "./source-step";
import { type Answered, prepareSave, type Publish, type SaveAsk, type SaveSteps, saveWith, sendRule, signRule } from "./save-tap";

/** A Save that was not sent: refused before any prompt, or cancelled. Whoever said why already showed it. */
class SaveNotSent extends Error {}

type Open = { ask: SaveAsk; handles: readonly string[]; settle: (failed: Error | null) => void; problem: Problem | null; rule?: Approval<SavedRule> };

/**
 * Saves from this tab. When what the Save saves isn't what the kept automatic deploy rule approves, the sheet shows the
 * rule and one passkey tap signs it with the Save. A caller's accepted retry of the same review, after the Store asked
 * to confirm a Volume loss, sends that answer again. `drop` forgets it when the caller cancels.
 */
export function useSaveTap(organizationSlug: string) {
  const writer = useStoreWriter(organizationSlug);
  const { queryClient } = useCollectionScope();
  const owner = useSessionOwner(organizationSlug);
  const [open, setOpen] = useState<Open | null>(null);
  const [busy, setBusy] = useState<"passkey" | "saving" | null>(null);
  const answered = useRef<Answered | null>(null);

  const ownerOf = ownerLookup(queryClient, organizationSlug);

  const steps: SaveSteps = {
    answered,
    commit: (command, handles) => writer.commit(command, handles).then(() => undefined),
    prepare: (command) => prepareSave(command, (gate) => prepareSaveTapServerFn({ data: { organizationSlug, environment: command.environment, gate } }), ownerOf)
      .catch(() => ({ kind: "refused", message: "Couldn't check automatic deploys. Try again." }) as const),
    ask: async (ask, handles) => {
      const failed = await new Promise<Error | null>((settle) => setOpen({ ask, handles, settle, problem: null }));
      if (failed !== null) throw failed;
    },
    held: (reason, unchecked) => toast.warning(unchecked ? "Saved. Pushes may wait for approval." : "Saved. Pushes wait for approval.", { description: reason }),
    refused: (message) => {
      toast.error(`${message} Nothing saved.`);
      return new SaveNotSent();
    },
  };

  const save = (command: Publish, handles: readonly string[] = []) => saveWith(steps, command, handles);

  function close(sheet: Open, failed: Error | null) {
    sheet.settle(failed);
    setOpen(null);
  }

  async function approve(current: Open) {
    let rule = current.rule;
    try {
      if (rule === undefined) {
        setBusy("passkey");
        try {
          rule = await signRule(current.ask, owner);
        } catch (error) {
          return setOpen({ ...current, problem: passkeyDeclined(error).problem });
        }
      }
      setBusy("saving");
      await rule.send((saved) => sendRule(steps, current.ask.command, { review: current.ask.review, rule: saved }, current.handles));
      close(current, null);
    } catch (error) {
      // The Store refused it: the caller asks its own question, or the writer already said why.
      if (error instanceof StoreRefused) return close(current, error);
      // The Store may have saved it: a resend carries the same Save and rule, and a stale one is refused.
      setOpen({ ...current, rule, problem: { message: "Couldn't reach Ployz Cloud. Try again." } });
    } finally {
      setBusy(null);
    }
  }

  const summary = open?.ask.draft.source.summary;
  const sheet = open === null || summary === undefined ? null : (
    <AlertDialog open onOpenChange={(next) => { if (!next && busy === null) close(open, new SaveNotSent()); }}>
      <AlertDialogContent className="flex max-h-[90dvh] flex-col sm:max-w-md">
        <AlertDialogHeader>
          <AlertDialogTitle>Automatic deploys</AlertDialogTitle>
          <AlertDialogDescription>
            {ruleApproves(summary)}.
            {open.ask.stops.length === 0 ? null : ` Takes services off ${open.ask.stops.join(", ")}.`}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <ChangeList draft={open.ask.draft} names={new Map()} rule={{ label: ruleSource(summary), details: <RuleSummaryList summary={summary} /> }} />
        {open.problem === null ? null : <ProblemAlert problem={open.problem} organizationSlug={organizationSlug} from="rule" />}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy !== null}>Cancel</AlertDialogCancel>
          <AlertDialogAction disabled={busy !== null} onClick={() => void approve(open)}>
            {busy === null ? null : <Spinner data-icon="inline-start" />}
            {busy === "saving" ? "Saving…" : open.rule !== undefined ? "Try again" : "Save"}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );

  return { save, drop: () => { answered.current = null; }, sheet };
}
