import type { PasskeyAssertion } from "@ployz/sdk";
import { vi } from "vitest";
import type { Approval, HeldSession, SessionStore } from "./browser-session";
import * as statement from "./passkey-statement";

/** A witness receipt as a Server serializes one: 96 bytes in lowercase hex. */
export const RECEIPT = "ab".repeat(96);

export function memorySessions(
  cloudNow: () => Promise<number> = async () => Date.now(),
  witness: SessionStore["witness"] = async () => RECEIPT,
): SessionStore & { readonly held: Map<string, HeldSession> } {
  const held = new Map<string, HeldSession>();
  return {
    held,
    cloudNow,
    witness,
    get: async (id) => held.get(id),
    all: async () => [...held.values()],
    put: async (session) => void held.set(session.id, session),
    delete: async (id) => void held.delete(id),
    clear: async () => held.clear(),
  };
}

export const approved = <A>(answer: A): Approval<A> => ({ answer, send: (deliver) => deliver(answer) });

const ASSERTION: PasskeyAssertion = { credential_id: "Y3JlZGVudGlhbA", authenticator_data: "ZGF0YQ", client_data_json: "e30", signature: "c2lnbmF0dXJl" };

export function passkeyPrompts() {
  const challenges = vi.spyOn(statement, "statementChallenge");
  const prompts = vi.spyOn(statement, "passkeyAnswer").mockResolvedValue(ASSERTION);
  return { purposes: () => challenges.mock.calls.map(([, purpose]) => purpose), prompts };
}
