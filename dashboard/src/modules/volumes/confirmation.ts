import type { ConfirmationTerms, MachineId } from "@ployz/sdk";
import type { Approval, SessionOwner } from "#/modules/passkeys/browser-session";
import { approveStep, asText, timedAt, VolumeNotApproved } from "#/modules/volumes/approval";

export const lossSeconds = (terms: ConfirmationTerms) => Math.min(...terms.volumes.map((volume) => Math.floor(volume.taken_at / 1000)));

export async function approvedConfirmation(
  owner: SessionOwner | null, terms: ConfirmationTerms, shown: { readonly service: string; readonly target: MachineId; readonly lossSeconds: number },
): Promise<Approval<string>> {
  if (terms.service !== shown.service || terms.target !== shown.target || terms.volumes.length === 0 || lossSeconds(terms) !== shown.lossSeconds) {
    throw new VolumeNotApproved("What your servers hold changed. Review it again.");
  }
  const { confirmationStep } = await import("@ployz/sdk/authority");
  return asText(await approveStep(owner, terms.cluster, (signer, at) => confirmationStep(timedAt(terms, at), signer)));
}
