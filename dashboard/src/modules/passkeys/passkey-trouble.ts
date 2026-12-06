import { asRecord } from "#/lib/json";
import type { StoreRefusal } from "#/lib/refusal";

/**
 * Why a passkey couldn't act from this browser, where Security has the fix: `unanswered` when the browser offered
 * none of the person's passkeys or they cancelled (WebAuthn tells no page which), `untrusted` when the Servers don't
 * trust the passkey.
 */
export type PasskeyTrouble = "unanswered" | "untrusted";

/** `recover` when every Server waits for `ployz recover` and the person's recovery code. */
export type Problem = { readonly message: string; readonly passkey?: PasskeyTrouble; readonly recover?: true };

export const SECURITY_FROM = ["deploy", "approval", "device", "preview", "rule", "private-access", "join", "trash"] as const;
export type SecurityFrom = (typeof SECURITY_FROM)[number];

export function refusalProblem(refusal: StoreRefusal): Problem {
  return asRecord(refusal.details)?.["passkey"] === "untrusted" ? { message: refusal.message, passkey: "untrusted" } : { message: refusal.message };
}

const SERVER_DISTRUSTS = ["the passkey is not approved on this Machine", "doesn't trust the passkey that approved"];

export function markUntrusted(refusal: StoreRefusal): StoreRefusal {
  if (!SERVER_DISTRUSTS.some((words) => refusal.message.includes(words))) return refusal;
  return { ...refusal, details: { ...asRecord(refusal.details), passkey: "untrusted" } };
}
