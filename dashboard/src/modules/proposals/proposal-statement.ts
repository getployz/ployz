import type { PasskeyAssertion, Signed } from "@ployz/sdk";
import type { QueryClient } from "@tanstack/react-query";
import { canonicalJson, projectJsonValue } from "#/lib/json";
import { type Approval, approve, type SessionOwner } from "#/modules/passkeys/browser-session";
import { type IdentityCard, statementChallenge } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";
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

export type StatementAnswer = { readonly passkey: PasskeyAssertion; readonly session?: never } | { readonly session: Signed; readonly passkey?: never };

export async function signProposal(
  queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, proposal: { readonly id: string; readonly steps: readonly ProposalStep[] },
  card: IdentityCard = "shown",
): Promise<Approval<StatementAnswer>> {
  const sealing = await freshSealing(queryClient, organizationSlug, () => new Error("Couldn't read your cluster.")).then(({ sealing }) => sealing, () => null);
  const statement = await proposalStatement(proposal);
  return approve({
    owner, cluster: sealing?.state === "ready" ? sealing.publicKey : null, purpose: "proposal", card,
    answer: async (_signer, sign) => {
      const signed = await sign(statement);
      const assertion = signed.assertions?.[0];
      return assertion === undefined ? { session: signed } : { passkey: assertion };
    },
  });
}

type LastRefusal<R> = { refused?: R };

export async function decideApproved<A, R extends { readonly ok: true } | { readonly ok: false; readonly message: string }>(
  approval: Approval<A>, decide: (answer: A) => Promise<R>,
): Promise<R> {
  const last: LastRefusal<R> = {};
  try {
    return await approval.send(async (answer) => {
      last.refused = undefined;
      const decided = await decide(answer);
      if (decided.ok) return decided;
      last.refused = decided;
      throw new Error(decided.message);
    });
  } catch (error) {
    if (last.refused === undefined) throw error;
    return last.refused;
  }
}
