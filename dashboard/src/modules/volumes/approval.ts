import { useRef, useState } from "react";
import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Signed, VolumeBirth } from "@ployz/sdk";
import { toErrorMessage } from "#/lib/error-message";
import { refusal } from "#/lib/refusal";
import { type Approval, approve, type SessionOwner, type Signer, type Signers } from "#/modules/passkeys/browser-session";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { markUntrusted, type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { freshSealing } from "#/modules/sealing/sealing.queries";
import { freshOperationId } from "#/modules/volumes/operation-id";
import { restoreLandsOn } from "#/modules/volumes/volumes";

const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class VolumeNotApproved extends Error {}

/** Refuses, before anything is signed, a restore whose staged birth doesn't begin on exactly `machine`. */
export function checkRestoreBirth(birth: VolumeBirth, machine: MachineId) {
  if (!restoreLandsOn(birth, machine)) {
    throw new VolumeNotApproved("This restore wasn't staged to land on that server. Discard the restored volume, then restore again.");
  }
}

export async function approvalTerms(queryClient: QueryClient, organizationSlug: string) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new VolumeNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new VolumeNotApproved(UNREAD);
  const now = Date.now();
  return { cluster: fresh.sealing.publicKey, operation: freshOperationId(), issued_at: now, expires_at: now + APPROVAL_WINDOW_MS };
}

type StepDraft = { readonly step: Signed["body"]; readonly bundle: string };

type Timed = { readonly issued_at: number; readonly expires_at: number };

export const timedAt = <T extends Timed>(terms: T, at: number): T => ({ ...terms, issued_at: at, expires_at: at + terms.expires_at - terms.issued_at });

export function approveStep(owner: SessionOwner | null, cluster: string, draft: (signer: Signer, at: number) => StepDraft, signers?: Signers): Promise<Approval<Signed>> {
  return approve({
    owner, cluster, purpose: "workflow", signers,
    answer: async (signer, sign) => {
      const drafted = draft(signer, Date.now());
      return { body: drafted.step, signatures: [], proposal: await sign(drafted.bundle) };
    },
  });
}

export const asText = (approval: Approval<Signed>): Approval<string> => ({
  get answer() {
    return JSON.stringify(approval.answer);
  },
  send: (deliver) => approval.send((signed) => deliver(JSON.stringify(signed))),
});

export type Approved<T> = { readonly approval: Approval<T>; readonly expiresAt: number };

export type Kept<T> = { held: (Approved<T> & { readonly what: string }) | null };

export async function sendApproved<T, R>(kept: Kept<T>, what: string, steps: {
  readonly approve: () => Promise<Approved<T>>;
  readonly send: (approval: T, expiresAt: number) => Promise<R>;
  readonly sending?: () => void;
}): Promise<R> {
  if (kept.held === null || kept.held.what !== what || Date.now() >= kept.held.expiresAt) {
    kept.held = null;
    kept.held = { ...await steps.approve(), what };
  }
  steps.sending?.();
  const { approval, expiresAt } = kept.held;
  return approval.send((answer) => steps.send(answer, expiresAt));
}

export function useKeptApproval<T>() {
  const kept = useRef<Kept<T>>({ held: null });
  const [state, setState] = useState<"idle" | "sending" | "failed">("idle");
  return {
    sending: state === "sending",
    retrying: state === "failed",
    drop: () => {
      kept.current.held = null;
      setState("idle");
    },
    run: async <R>(what: string, steps: { readonly approve: () => Promise<Approved<T>>; readonly send: (approval: T) => Promise<R> }) => {
      try {
        const sent = await sendApproved(kept.current, what, { ...steps, sending: () => setState("sending") });
        kept.current.held = null;
        setState("idle");
        return sent;
      } catch (error) {
        setState(kept.current.held === null ? "idle" : "failed");
        throw error;
      }
    },
  };
}

export function volumeProblem<T>(error: T, fallback: string): Problem {
  if (error instanceof PasskeyDeclined) return error.problem;
  return refusalProblem(markUntrusted(refusal("refused", toErrorMessage(error, fallback))));
}
