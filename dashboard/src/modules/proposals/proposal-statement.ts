import type { PasskeyAssertion } from "@ployz/sdk";
import { canonicalJson, projectJsonValue } from "#/lib/json";
import { approve } from "#/modules/passkeys/passkey-approval";
import { type IdentityCard, statementChallenge } from "#/modules/passkeys/passkey-statement";
import type { ProposalStep } from "#/modules/proposals/proposal";

const hex = (bytes: ArrayBuffer) => Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, "0")).join("");

const digest = async (text: string) => hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));

/** The statement body a passkey signs to approve `proposal` as it stands. */
export async function proposalStatement(proposal: { readonly id: string; readonly steps: readonly ProposalStep[] }) {
  const steps = await Promise.all(proposal.steps.map(async (step, index) =>
    ({ index, verb: step.verb, digest: await digest(canonicalJson(projectJsonValue(step) ?? null)) })));
  return canonicalJson({ proposal: proposal.id, steps });
}

/**
 * The operation ID a Deploy's bundle carries to approve the proposal whose statement is `body`: the first half of the
 * challenge a passkey would answer for that statement on its own.
 */
export const statementOperation = async (body: string) =>
  hex((await statementChallenge(body, "proposal")).buffer).slice(0, 32);

export async function signProposal(
  proposal: { readonly id: string; readonly steps: readonly ProposalStep[] }, card: IdentityCard = "shown",
): Promise<PasskeyAssertion> {
  const statement = await proposalStatement(proposal);
  return approve({
    purpose: "proposal", card,
    answer: async (sign) => {
      const assertion = (await sign(statement)).assertions?.[0];
      if (assertion === undefined) throw new Error("Your passkey didn't answer. Try again.");
      return assertion;
    },
  });
}
