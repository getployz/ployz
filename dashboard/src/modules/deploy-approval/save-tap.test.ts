import type { RuleView, SavedRule } from "@ployz/sdk";
import { autoDeployRuleEndBody } from "@ployz/sdk/authority";
import { describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { StoreRefused } from "#/lib/refusal";
import type { SaveTap } from "./deploy-tap.server";
import { kept, placed, ready, signedRule, view } from "./rule-view.test-fixture";
import { type Answered, prepareSave, type Publish, type SaveAsk, type SaveSteps, saveWith, sendRule } from "./save-tap";
import { priorOf } from "./source-step";

const here = { project: "shop", environment: "production" };
const save: Publish = { command: "publish", environment: here, version: "v1", accept_volume_loss: [], message: null };

/** Cloud's reads of `staged`, and the gate it answers once asked. */
const reads = (staged: RuleView, gate: Extract<SaveTap, { kind: "view" }>["tap"]) =>
  vi.fn(async (asked: boolean): Promise<SaveTap> => ({ kind: "view", view: staged, tap: asked ? gate : null }));

const owner = async () => ({ ownerId: 7 });

describe("prepareSave", () => {
  it("saves with no Server reached when the person ended automatic deploys", async () => {
    const ended = view(kept());
    const read = reads(view({ body: autoDeployRuleEndBody(ended, { issued_at: 2_000, signer: "passkey" }).body, signatures: [] }), null);

    expect(await prepareSave(save, read, owner)).toEqual({ kind: "save", command: save });
    expect(read.mock.calls).toEqual([[false]]);
  });

  it("saves without the rule and says why when no passkey can be asked", async () => {
    const message = "Your servers don't trust your passkey. Add it under Account, Passkeys, or run ployz deploy.";
    const read = reads(view(), { kind: "refused", message });

    expect(await prepareSave(save, read, owner)).toEqual({ kind: "save", command: save, held: message });
  });

  it("saves without the rule and says why when GitHub can't name the owner", async () => {
    const read = reads(view(), ready);
    const unread = async () => ({ problem: "Couldn't read acme/web on GitHub." });

    expect(await prepareSave(save, read, unread)).toEqual({ kind: "save", command: save, held: "Couldn't read acme/web on GitHub." });
  });

  it("says pushes wait when someone who can't deploy saves what the rule doesn't cover", async () => {
    const read = async (): Promise<SaveTap> => ({ kind: "unsigned", view: view() });

    expect(await prepareSave(save, read, owner)).toMatchObject({ kind: "save", command: save, held: expect.any(String) });
  });

  it("says pushes may wait when it can't check a placed Service's Servers against the rule", async () => {
    const rule = signedRule(placed());
    const read = reads(view(rule, placed()), { kind: "refused", message: "Couldn't reach your servers. Try again." });

    expect(await prepareSave(save, read, owner)).toEqual({ kind: "save", command: save, held: "Couldn't reach your servers. Try again.", unchecked: true });
  });

  it("saves without the rule when the read for the passkey is refused", async () => {
    const read = vi.fn<(gate: boolean) => Promise<SaveTap>>()
      .mockResolvedValueOnce({ kind: "view", view: view(), tap: null })
      .mockResolvedValueOnce({ kind: "refused", message: "Couldn't read production." });

    expect(await prepareSave(save, read, owner)).toEqual({ kind: "save", command: save, held: "Couldn't read production." });
  });

  // Catches the switch sending a Save with no rule, which reads as on to no one and stages nothing new.
  it("turning automatic deploys on saves nothing when it can't sign the rule", async () => {
    const main = { repository_id: 11, branch: "main", shown: null };

    expect(await prepareSave(save, reads(view(), { kind: "off" }), owner, 1_000, main)).toMatchObject({ kind: "refused" });
    expect(await prepareSave({ ...save, version: "v0" }, reads(view(), ready), owner, 1_000, main)).toMatchObject({ kind: "refused" });
  });

  // Catches a stale tab's Approve again turning back on a rule another tab ended or moved since it loaded.
  it("turning automatic deploys on signs nothing once the kept rule changed since the page showed it", async () => {
    const stale = { repository_id: 11, branch: "main", shown: null };

    expect(await prepareSave(save, reads(view(kept()), ready), owner, 1_000, stale))
      .toEqual({ kind: "refused", message: "This environment changed since the page loaded. Reload." });
  });

  // Catches Approve again drafting with the page's shown rule beside the branch, which the draft refuses outright.
  it("turning automatic deploys on for the rule the page showed asks for it", async () => {
    const shown = view(kept(), { ...placed(), name: "web" });
    const main = { repository_id: 11, branch: "main", shown: priorOf(shown) };

    expect(await prepareSave(save, reads(shown, ready), owner, 1_000, main)).toMatchObject({ kind: "ask" });
  });

  it("refuses only when the staged read fails", async () => {
    const read = async (): Promise<SaveTap> => ({ kind: "refused", message: "Couldn't read production." });

    expect(await prepareSave(save, read, owner)).toEqual({ kind: "refused", message: "Couldn't read production." });
  });
});

describe("saveWith", () => {
  it("sends a confirmed retry with the rule answered for its review, even once a fresh read needs none", async () => {
    const rule = asTestDouble<SavedRule>()({ prior: { rule: "9".repeat(32), generation: 3 } });
    const ask = asTestDouble<SaveAsk>()({ command: save, review: "v1" });
    const sent: Publish[] = [];
    const steps: SaveSteps = {
      answered: { current: null as Answered | null },
      commit: async (command) => {
        sent.push(command);
        if (sent.length === 1) throw new StoreRefused({ code: "confirmation_required", message: "Deletes data", details: null });
      },
      // The kept rule ended between the tap and the confirmation: a fresh read signs nothing.
      prepare: vi.fn().mockResolvedValueOnce({ kind: "ask", ask }).mockResolvedValue({ kind: "save", command: save }),
      ask: (asked, handles) => sendRule(steps, asked.command, { review: asked.review, rule }, handles),
      held: vi.fn(),
      refused: () => new Error("refused"),
    };

    await expect(saveWith(steps, save, ["confirmation_required"])).rejects.toBeInstanceOf(StoreRefused);
    const confirmed = { ...save, version: "v1#loss-k3x9", accept_volume_loss: ["data"] };
    await saveWith(steps, confirmed, ["confirmation_required"]);

    expect(sent[1]).toEqual({ ...confirmed, rule });
  });
});
