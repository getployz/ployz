import type { PasskeyAssertion } from "@ployz/sdk";
import { vi } from "vitest";
import * as statement from "./passkey-statement";

const ASSERTION: PasskeyAssertion = { credential_id: "Y3JlZGVudGlhbA", authenticator_data: "ZGF0YQ", client_data_json: "e30", signature: "c2lnbmF0dXJl" };

export function passkeyPrompts() {
  const challenges = vi.spyOn(statement, "statementChallenge");
  const prompts = vi.spyOn(statement, "passkeyAnswer").mockResolvedValue(ASSERTION);
  return { purposes: () => challenges.mock.calls.map(([, purpose]) => purpose), prompts };
}
