import { refusal } from "#/lib/refusal";
import { PasskeyDeclined } from "./passkey-statement";
import { markUntrusted, refusalProblem } from "./passkey-trouble";

/** Servers take an approval for 15 minutes. */
export const ANSWER_KEPT_MS = 10 * 60_000;

export type Kept<T> = { readonly what: string; readonly answer: T; readonly until: number };

/** `kept` while it still answers `what`, so a failed call is tried again with the same bytes and no second prompt. */
export async function keptAnswer<T>(kept: Kept<T> | null, what: string, ask: () => Promise<T>, until = Date.now() + ANSWER_KEPT_MS): Promise<Kept<T>> {
  if (kept !== null && kept.what === what && Date.now() < kept.until) return kept;
  return { what, answer: await ask(), until };
}

export function serverDistrust<T>(error: T): T | PasskeyDeclined {
  if (!(error instanceof Error) || error instanceof PasskeyDeclined) return error;
  return refusalProblem(markUntrusted(refusal("forbidden", error.message))).passkey === "untrusted"
    ? new PasskeyDeclined({ message: "Your servers don't trust your passkey yet.", passkey: "untrusted" })
    : error;
}
