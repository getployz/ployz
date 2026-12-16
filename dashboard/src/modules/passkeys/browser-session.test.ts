import type { SessionSigned, Signed } from "@ployz/sdk";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  approve, type Ask, endSession, forgetIfSessionOver, keepSessionsIn, liveSession, liveSessionIn, onSessionChange, SERVER_CLOCK_AHEAD_MARGIN_MS,
  warmCloudClock,
} from "./browser-session";
import { memorySessions, passkeyPrompts, RECEIPT } from "./browser-session.test-fixture";
import { signingInput } from "./passkey-statement";

const CLUSTER = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
const ada = { user: "ada", organization: "acme" };
const place = { ...ada, cluster: CLUSTER };

const ask = (more: Partial<Ask<Signed>> = {}): Ask<Signed> => ({
  owner: ada, cluster: CLUSTER, purpose: "workflow",
  answer: (signer, sign) => sign(JSON.stringify({ cluster: CLUSTER, signer })),
  ...more,
});

const signer = (signed: Signed) => (JSON.parse(signed.body) as { signer: string }).signer;

let sessions: ReturnType<typeof memorySessions>;
let restore: () => void;
let passkey: ReturnType<typeof passkeyPrompts>;

beforeEach(() => {
  sessions = memorySessions();
  restore = keepSessionsIn(sessions);
  passkey = passkeyPrompts();
});

afterEach(() => {
  restore();
  vi.restoreAllMocks();
});

describe("approving", () => {
  it("starts a session with one passkey prompt, then approves in it with no prompt", async () => {
    const first = await approve(ask());
    expect(passkey.purposes()).toEqual(["session"]);
    expect(signer(first.answer)).toBe("session");
    expect(first.answer.session).toBeDefined();

    const second = await approve(ask());
    expect(passkey.prompts).toHaveBeenCalledTimes(1);
    expect(second.answer.session).toEqual(first.answer.session);
    const held = await liveSession(place);
    if (held === null) throw new Error("no session");
    const key = await crypto.subtle.importKey("raw", Uint8Array.from(Buffer.from(held.publicKey, "hex")), { name: "Ed25519" }, false, ["verify"]);
    const signature = Uint8Array.from(Buffer.from(second.answer.signatures[0]?.signature ?? "", "hex"));
    expect(await crypto.subtle.verify({ name: "Ed25519" }, key, signature, signingInput(second.answer.body, "workflow"))).toBe(true);
  });

  it("starts its grant on Cloud's clock read ahead of the press, never ahead of it", async () => {
    const cloud = vi.fn(async () => Date.now() - 5_000);
    restore();
    restore = keepSessionsIn(memorySessions(cloud));
    warmCloudClock();
    await vi.waitFor(() => expect(cloud).toHaveBeenCalledTimes(1));
    const { answer } = await approve(ask());
    expect(cloud).toHaveBeenCalledTimes(1);
    expect((JSON.parse(answer.session?.body ?? "{}") as { issued_at: number }).issued_at).toBeLessThanOrEqual(Date.now() - 4_000);
  });

  it("dates the session by Cloud's clock when it runs behind this browser's", async () => {
    restore();
    const behind = Date.now() - 120_000;
    restore = keepSessionsIn(memorySessions(async () => behind));
    const { answer } = await approve(ask());
    expect((JSON.parse(answer.session?.body ?? "{}") as { issued_at: number }).issued_at).toBe(behind);
  });

  it("asks the passkey for the approval itself when Cloud's clock can't be read", async () => {
    restore();
    restore = keepSessionsIn(memorySessions(() => Promise.reject(new Error("offline"))));
    const { answer } = await approve(ask());
    expect(passkey.purposes()).toEqual(["workflow"]);
    expect(signer(answer)).toBe("passkey");
    expect(answer.assertions).toHaveLength(1);
  });

  it("signs what changes lasting authority with the passkey, and starts no session for it", async () => {
    const { answer } = await approve(ask({ signers: "passkey" }));
    expect(passkey.purposes()).toEqual(["workflow"]);
    expect(signer(answer)).toBe("passkey");
    expect(sessions.held.size).toBe(0);
  });

  it("drops the session and asks the passkey once when a Server says the session is over", async () => {
    const approval = await approve(ask());
    const deliver = vi.fn(async (sent: Signed) => {
      if (sent.session !== undefined) throw new Error("the approval expired");
      return signer(sent);
    });

    expect(await approval.send(deliver)).toBe("passkey");
    expect(deliver).toHaveBeenCalledTimes(2);
    expect(passkey.purposes()).toEqual(["session", "workflow"]);
    expect(sessions.held.size).toBe(0);
  });

  it("keeps the session and asks the passkey once when a Server won't take it for this", async () => {
    const approval = await approve(ask());
    const deliver = vi.fn(async (sent: Signed) => {
      if (sent.session !== undefined) throw new Error("approval refused: a session may not approve a key change; approve it with the passkey");
      return signer(sent);
    });

    expect(await approval.send(deliver)).toBe("passkey");
    expect(deliver).toHaveBeenCalledTimes(2);
    expect(passkey.purposes()).toEqual(["session", "workflow"]);
    expect(await liveSession(place)).not.toBeNull();
    await approve(ask());
    expect(passkey.prompts).toHaveBeenCalledTimes(2);
  });

  it("has a Server witness what Cloud keeps, and carries its receipt on the exact statement signed", async () => {
    const witness = vi.fn(async (_: string, _signed: SessionSigned): Promise<string | null> => RECEIPT);
    restore();
    restore = keepSessionsIn(memorySessions(undefined, witness));
    const kept = await approve(ask({ signers: { witnessed: "rule" }, purpose: "rule" }));
    expect(signer(kept.answer)).toBe("session");
    expect(kept.answer.witness).toBe(RECEIPT);
    const { witness: _receipt, ...witnessed } = kept.answer;
    expect(witness).toHaveBeenCalledWith("acme", { kind: "rule", statement: witnessed });
  });

  it("puts a bundle's receipt on the bundle each step carries, not on the step", async () => {
    restore();
    restore = keepSessionsIn(memorySessions(undefined, async () => RECEIPT));
    const step = await approve(ask({
      signers: { witnessed: "bundle" },
      answer: async (signer, sign) => ({ body: "step", signatures: [], proposal: await sign(JSON.stringify({ cluster: CLUSTER, signer })) }),
    }));
    expect(step.answer.witness).toBeUndefined();
    expect(step.answer.proposal?.witness).toBe(RECEIPT);
    expect(await step.send(async (sent) => JSON.parse(JSON.stringify(sent)) as Signed)).toEqual(step.answer);
  });

  it.each([
    ["refuses", async (): Promise<string | null> => { throw new Error("unknown call"); }],
    ["has no Server witness it", async () => null],
    ["answers something that isn't a receipt", async () => "AB".repeat(96)],
    ["answers a short receipt", async () => "ab".repeat(95)],
  ])("signs with the passkey, and carries no receipt, when Cloud %s", async (_, witness) => {
    restore();
    restore = keepSessionsIn(memorySessions(undefined, witness));
    const refused = await approve(ask({ signers: { witnessed: "rule" }, purpose: "rule" }));
    expect(signer(refused.answer)).toBe("passkey");
    expect(refused.answer.witness).toBeUndefined();
    expect(passkey.purposes()).toEqual(["session", "rule"]);
    expect(await liveSession(place)).not.toBeNull();
  });

  it("sends any other refusal back as it is, with no prompt", async () => {
    const approval = await approve(ask());
    await expect(approval.send(async () => { throw new Error("redis: create Container failed: Couldn't pull the image."); })).rejects.toThrow("pull the image");
    expect(passkey.prompts).toHaveBeenCalledTimes(1);
  });
});

describe("a browser session", () => {
  it("asks the passkey again once its grant reaches its end", async () => {
    await approve(ask());
    const started = await liveSession(place);
    const end = started?.expiresAt ?? 0;

    expect(await liveSession(place, end - SERVER_CLOCK_AHEAD_MARGIN_MS - 1)).not.toBeNull();
    expect(await liveSession(place, end - SERVER_CLOCK_AHEAD_MARGIN_MS)).toBeNull();
    expect(sessions.held.size).toBe(0);

    await approve(ask());
    expect(passkey.purposes()).toEqual(["session", "session"]);
  });

  it("deletes the key on End in every tab, and its key signs the End the Servers check", async () => {
    await approve(ask());
    const session = await liveSession(place);
    if (session === null) throw new Error("no Ed25519 here");
    const told = vi.fn();
    const stop = onSessionChange(told);
    const end = await endSession(session);
    stop();

    expect(sessions.held.size).toBe(0);
    expect(told).toHaveBeenCalled();
    expect(end.session).toEqual(session.grant);
    const key = await crypto.subtle.importKey("raw", Uint8Array.from(Buffer.from(session.publicKey, "hex")), { name: "Ed25519" }, false, ["verify"]);
    const signature = Uint8Array.from(Buffer.from(end.signatures[0]?.signature ?? "", "hex"));
    expect(await crypto.subtle.verify({ name: "Ed25519" }, key, signature, signingInput(end.body, "session"))).toBe(true);
    expect(await liveSession(place)).toBeNull();
  });

  it("is never used by another person signing in to the same browser", async () => {
    await approve(ask());
    const grace = { user: "grace", organization: "acme" };

    expect(await liveSessionIn(grace)).toBeNull();
    await approve(ask({ owner: grace }));
    expect(passkey.purposes()).toEqual(["session", "session"]);
    expect(sessions.held.size).toBe(2);
  });

  it("is dropped when a Deployment says a Server took it as ended or expired, so the next deploy asks", async () => {
    await approve(ask());
    expect(await forgetIfSessionOver(ada, "api: create Container failed: Couldn't pull the image.")).toBe(false);
    expect(sessions.held.size).toBe(1);

    expect(await forgetIfSessionOver(ada, "redis: create Container failed: The session that approved this deploy ended. Deploy again.")).toBe(true);
    expect(sessions.held.size).toBe(0);

    await approve(ask());
    expect(await forgetIfSessionOver(ada, "api: create Container failed: This approval expired. Deploy again.")).toBe(true);
    expect(passkey.purposes()).toEqual(["session", "session"]);
  });
});
