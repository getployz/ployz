import { useRef, useState } from "react";
import type { QueryClient } from "@tanstack/react-query";
import type { Signed } from "@ployz/sdk";
import { toErrorMessage } from "#/lib/error-message";
import { refusal } from "#/lib/refusal";
import { PasskeyDeclined, passkeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { markUntrusted, type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { freshSealing } from "#/modules/sealing/sealing.queries";
import { freshOperationId } from "#/modules/volumes/operation-id";

const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class VolumeNotApproved extends Error {}

export async function approvalTerms(queryClient: QueryClient, organizationSlug: string) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new VolumeNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new VolumeNotApproved(UNREAD);
  const now = Date.now();
  return { cluster: fresh.sealing.publicKey, operation: freshOperationId(), issued_at: now, expires_at: now + APPROVAL_WINDOW_MS };
}

export async function signStep(draft: { readonly step: Signed["body"]; readonly bundle: string }): Promise<Signed> {
  try {
    return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

/** A passkey's answer and when Servers stop taking it. */
export type Approved<T> = { readonly approval: T; readonly expiresAt: number };

export type Kept<T> = { held: (Approved<T> & { readonly what: string }) | null };

/**
 * Sends the approval of `what`: the one `kept` holds while it is still good, so a try after a failed send carries the
 * same bytes and asks the person nothing, else a fresh one from `approve`.
 */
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
  return steps.send(kept.held.approval, kept.held.expiresAt);
}

/** One surface's approval, kept across its failed sends until `drop`: `retrying` once a send failed, `sending` while one runs. */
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

/** Why a Volume action didn't go through: a passkey's trouble as it is, and a Server's distrust of the passkey with its way on. */
export function volumeProblem<T>(error: T, fallback: string): Problem {
  if (error instanceof PasskeyDeclined) return error.problem;
  return refusalProblem(markUntrusted(refusal("refused", toErrorMessage(error, fallback))));
}
