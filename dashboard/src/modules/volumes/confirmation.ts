/**
 * A Data Loss Confirmation as the browser approves it: the Engine reads its terms (the Service's birth, the Servers it
 * goes past, the target and each Volume's point), the ployz-core code its target checks it with writes the step here,
 * and the person's passkey answers it with one prompt. The browser refuses terms for another Server or another point
 * than the dialog showed. Cloud only carries the step.
 */
import type { ConfirmationTerms, MachineId, Signed } from "@ployz/sdk";
import { confirmationStep } from "@ployz/sdk/authority";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";

export class ConfirmationNotApproved extends Error {}

/** The earliest point the terms start a Volume from, in Unix seconds: writes after it may be lost. */
export const lossSeconds = (terms: ConfirmationTerms) => Math.min(...terms.volumes.map((volume) => Math.floor(volume.taken_at / 1000)));

/** The person's passkey approval of `terms`, as JSON text, once they match what the dialog showed. */
export async function approvedConfirmation(terms: ConfirmationTerms, shown: { readonly target: MachineId; readonly lossSeconds: number }): Promise<string> {
  if (terms.target !== shown.target || terms.volumes.length === 0 || lossSeconds(terms) !== shown.lossSeconds) {
    throw new ConfirmationNotApproved("What your servers hold changed. Review it again.");
  }
  const draft = confirmationStep(terms);
  try {
    const approval: Signed = { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
    return JSON.stringify(approval);
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new ConfirmationNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new ConfirmationNotApproved("Your passkey didn't answer. Try again.");
    throw new ConfirmationNotApproved("Your browser couldn't use a passkey here.");
  }
}
