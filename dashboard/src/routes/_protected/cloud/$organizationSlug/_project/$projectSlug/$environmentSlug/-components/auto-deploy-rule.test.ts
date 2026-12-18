import { afterEach, describe, expect, it, vi } from "vitest";
import { hex } from "#/lib/bytes";
import { kept, view } from "#/modules/deploy-approval/rule-view.test-fixture";
import { keptRules } from "#/modules/deploy-approval/source-step";
import { approveRuleEnd, draftEnd, RuleRefused } from "./auto-deploy-rule";

const only = (on: ReturnType<typeof view>) => {
  const [rule] = keptRules(on);
  if (rule === undefined) throw new Error("the view keeps a rule");
  return rule;
};

const sha256 = async (text: string) => hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));

describe("draftEnd", () => {
  it("turns the rule off with its next generation, and refuses once it is off", async () => {
    const on = view(kept());
    const ended = await draftEnd(on, only(on), 5_000);
    expect(JSON.parse(ended.body)).toMatchObject({ generation: 2, ended: true, issued_at: 5_000, signer: "passkey" });
    const off = view({ body: ended.body, signatures: [] });
    expect(only(off).ended).toBe(true);
    await expect(draftEnd(off, only(off))).rejects.toThrow(RuleRefused);
  });
});

describe("approveRuleEnd", () => {
  afterEach(() => void vi.unstubAllGlobals());

  it("answers the rule's own challenge with a passkey prompt, carrying no signature", async () => {
    const bytes = (text: string) => new TextEncoder().encode(text).buffer;
    const get = vi.fn(async (_options: CredentialRequestOptions) => ({
      rawId: bytes("credential"),
      response: { authenticatorData: bytes("data"), clientDataJSON: bytes("{}"), signature: bytes("signature") },
    }));
    vi.stubGlobal("location", { hostname: "localhost" });
    vi.stubGlobal("navigator", { credentials: { get } });
    const on = view(kept());
    const draft = await draftEnd(on, only(on), 5_000);
    const { answer: signed } = await approveRuleEnd(null, null, on, only(on), 5_000);
    expect(signed).toEqual({
      body: draft.body,
      signatures: [],
      assertions: [{ credential_id: "Y3JlZGVudGlhbA", authenticator_data: "ZGF0YQ", client_data_json: "e30", signature: "c2lnbmF0dXJl" }],
    });
    const challenge = get.mock.calls[0]?.[0].publicKey?.challenge;
    expect(hex(challenge as Uint8Array)).toBe(await sha256(`ployz-authority/v1\nrule\n${draft.body}`));
    expect(get.mock.calls[0]?.[0].publicKey).toMatchObject({ rpId: "localhost", userVerification: "discouraged" });
  });

  it("shows a passkey that didn't answer", async () => {
    vi.stubGlobal("location", { hostname: "localhost" });
    vi.stubGlobal("navigator", { credentials: { get: async () => null } });
    const on = view(kept());
    await expect(approveRuleEnd(null, null, on, only(on))).rejects.toThrow("Your passkey didn't answer. Try again.");
  });
});
