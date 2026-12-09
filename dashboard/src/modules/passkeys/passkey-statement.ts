/**
 * A passkey's own answer to one statement. The browser writes the statement's canonical body, and the person's passkey
 * answers a challenge that is the digest of its signing input, so the answer covers that body and nothing else. No
 * browser key is lent and nothing outlives the prompt.
 *
 * Servers take such an answer for an automatic deploy rule, which stands for every future push, for one commit a
 * preview builds, and for a Private Access approval, which names the one sealed key a router may join a tailnet with.
 * Cloud takes one for a Proposal's approval. Every passkey prompt in the dashboard goes through `passkeyAnswer`, behind
 * the identity step, except one `direct` from the press that asked for it.
 */
import type { PasskeyAssertion, Signed } from "@ployz/sdk";
import { base64url } from "#/lib/bytes";
import { identityStep } from "./identity-step";
import type { Problem } from "./passkey-trouble";

/**
 * What a signature is for, as `keys::Purpose` names it. Each purpose signs under its own prefix. `proposal` is Cloud's
 * own, for a Proposal's approval, which no Server takes.
 */
export type Purpose = "workflow" | "rule" | "commit" | "proposal" | "recovery" | "session";

const encoder = new TextEncoder();

/** The bytes a key signs, and a passkey's challenge hashes: `ployz-authority/v1`, the purpose, and the body. */
export const signingInput = (body: string, purpose: Purpose = "workflow") =>
  encoder.encode(`ployz-authority/v1\n${purpose}\n${body}`);

/** The challenge a passkey answers for a statement of `purpose`: the SHA-256 of its signing input. */
export const statementChallenge = async (body: string, purpose: Purpose) =>
  new Uint8Array(await crypto.subtle.digest("SHA-256", signingInput(body, purpose)));

export class PasskeyDeclined extends Error {
  constructor(readonly problem: Problem) {
    super(problem.message);
  }
}

const UNANSWERED = "Your passkey didn't answer. Try again.";

export function passkeyDeclined<T>(error: T): PasskeyDeclined {
  if (error instanceof PasskeyDeclined) return error;
  if (error instanceof Error && error.name === "NotAllowedError") return new PasskeyDeclined({ message: UNANSWERED, passkey: "unanswered" });
  return new PasskeyDeclined({ message: "Your browser couldn't use a passkey here." });
}

const fromBase64url = (text: string) => {
  const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(binary, (character) => character.charCodeAt(0));
};

/** The one passkey a prompt may use: its credential, and its code to name it if another answers. */
export type OnlyPasskey = { readonly credentialId: string; readonly code: string };

export type PrfAnswer = { readonly assertion: PasskeyAssertion; readonly prf: Uint8Array<ArrayBuffer> | null };

export function passkeyAnswer(challenge: Uint8Array<ArrayBuffer>, only: readonly OnlyPasskey[] | undefined, prfSalt: Uint8Array<ArrayBuffer>): Promise<PrfAnswer>;
export function passkeyAnswer(challenge: Uint8Array<ArrayBuffer>, only?: readonly OnlyPasskey[]): Promise<PasskeyAssertion>;
export function passkeyAnswer(
  challenge: Uint8Array<ArrayBuffer>, only?: readonly OnlyPasskey[], prfSalt?: Uint8Array<ArrayBuffer>,
): Promise<PasskeyAssertion | PrfAnswer> {
  return identityStep(
    () => promptPasskey(challenge, only, prfSalt),
    (error) => {
      const { problem } = passkeyDeclined(error);
      return problem.passkey === undefined ? null : problem;
    },
    () => new PasskeyDeclined({ message: "", cancelled: true }),
  );
}

function promptPasskey(challenge: Uint8Array<ArrayBuffer>, only?: readonly OnlyPasskey[]): Promise<PasskeyAssertion>;
function promptPasskey(challenge: Uint8Array<ArrayBuffer>, only?: readonly OnlyPasskey[], prfSalt?: Uint8Array<ArrayBuffer>): Promise<PasskeyAssertion | PrfAnswer>;
async function promptPasskey(
  challenge: Uint8Array<ArrayBuffer>, only?: readonly OnlyPasskey[], prfSalt?: Uint8Array<ArrayBuffer>,
): Promise<PasskeyAssertion | PrfAnswer> {
  const allowCredentials = only?.map((passkey) => ({ type: "public-key" as const, id: fromBase64url(passkey.credentialId) }));
  const extensions = prfSalt === undefined ? undefined : { prf: { eval: { first: prfSalt } } };
  // SAFETY: a `publicKey` get request answers with a public key credential, or null.
  const credential = await navigator.credentials.get({
    publicKey: { challenge, rpId: location.hostname, userVerification: prfSalt === undefined ? "discouraged" : "required", timeout: 60_000, allowCredentials, extensions },
  }) as PublicKeyCredential | null;
  if (credential === null) throw new PasskeyDeclined({ message: UNANSWERED, passkey: "unanswered" });
  if (only !== undefined && !only.some((passkey) => base64url(credential.rawId) === passkey.credentialId)) {
    throw new PasskeyDeclined({ message: `Use passkey ${only.map((passkey) => passkey.code).join(" or ")}. The one you used isn't trusted here.`, passkey: "untrusted" });
  }
  // SAFETY: a `publicKey` get request answers with an assertion response.
  const response = credential.response as AuthenticatorAssertionResponse;
  const assertion = {
    credential_id: base64url(credential.rawId),
    authenticator_data: base64url(response.authenticatorData),
    client_data_json: base64url(response.clientDataJSON),
    signature: base64url(response.signature),
  };
  if (prfSalt === undefined) return assertion;
  const first = credential.getClientExtensionResults().prf?.results?.first;
  return { assertion, prf: first === undefined ? null : new Uint8Array(first instanceof ArrayBuffer ? first : first.buffer.slice(first.byteOffset, first.byteOffset + first.byteLength)) };
}

/** How a passkey prompt opens: behind the identity step, or `direct` from the press that asked for it. */
export type Opening = "step" | "direct";

/**
 * `body`, a statement of `purpose` in canonical form, answered by the person's passkey with a prompt of its own. The
 * envelope carries no signature and no grant: the answer is the approval.
 */
export async function signWithPasskey(body: string, purpose: Purpose, only?: readonly OnlyPasskey[], opening: Opening = "step"): Promise<Signed> {
  const challenge = await statementChallenge(body, purpose);
  const assertion = opening === "direct" ? await promptPasskey(challenge, only) : await passkeyAnswer(challenge, only);
  return { body, signatures: [], assertions: [assertion] };
}

/** `prompt`'s answer, or what to tell a person whose passkey didn't give one. */
export async function askPasskey<T>(prompt: () => Promise<T>): Promise<{ readonly ok: true; readonly value: T } | { readonly ok: false; readonly problem: Problem }> {
  try {
    return { ok: true, value: await prompt() };
  } catch (error) {
    return { ok: false, problem: passkeyDeclined(error).problem };
  }
}

export const problemOf = <T>(error: T, words: (error: T) => string): Problem =>
  error instanceof PasskeyDeclined ? error.problem : { message: words(error) };
