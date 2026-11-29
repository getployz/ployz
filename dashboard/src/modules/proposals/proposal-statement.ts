/**
 * What one passkey tap approves: a Proposal's id and its steps in order, each by the digest of the step as the card
 * showed it. The browser writes it from the proposal it drew, and Cloud writes it again from the row before it
 * approves, so a step added, dropped, swapped or changed since the card drew it is a different statement.
 *
 * Only Cloud checks it, under the `proposal` purpose, which no Server takes. A Deploy's tap that signs versions signs
 * the Servers' bundle instead, and binds this statement as that bundle's operation, so one prompt covers both.
 */
import { canonicalJson, projectJsonValue } from "#/lib/json";
import { passkeyAnswer, statementChallenge } from "#/modules/passkeys/passkey-statement";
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

/** The person's passkey answering `proposal`'s statement, with a prompt of its own, as an approval carries it. */
export async function signProposal(proposal: { readonly id: string; readonly steps: readonly ProposalStep[] }) {
  return { passkey: await passkeyAnswer(await statementChallenge(await proposalStatement(proposal), "proposal")) };
}
