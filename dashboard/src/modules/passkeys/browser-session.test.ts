import type { Signed } from "@ployz/sdk";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { removeInSession } from "#/modules/machines/removal-approval";
import {
  answerInSession, endSession, forgetIfSessionOver, keepSessionsIn, liveSession, liveSessionIn, onSessionChange, SERVER_CLOCK_AHEAD_MARGIN_MS, sessionFor,
  warmCloudClock,
} from "./browser-session";
import { memorySessions } from "./browser-session.test-fixture";
import * as passkeys from "./passkey-statement";

const CLUSTER = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
const ada = { user: "ada", organization: "acme" };
const place = { ...ada, cluster: CLUSTER };
const body = (signer: string) => JSON.stringify({ cluster: CLUSTER, signer });

let sessions: ReturnType<typeof memorySessions>;
let restore: () => void;
let prompt: { mock: { calls: unknown[][] } };

beforeEach(() => {
  sessions = memorySessions();
  restore = keepSessionsIn(sessions);
  prompt = vi.spyOn(passkeys, "signWithPasskey").mockImplementation(async (signed) => ({ body: signed, signatures: [], assertions: [] }));
});

afterEach(() => {
  restore();
  vi.restoreAllMocks();
});

describe("a browser session", () => {
  it("isn't started when Cloud's clock can't be read, so the passkey answers the action itself", async () => {
    restore();
    restore = keepSessionsIn(memorySessions(() => Promise.reject(new Error("offline"))));
    expect(await sessionFor(place)).toBeNull();
    expect(prompt.mock.calls).toEqual([]);
  });

  it("starts its grant on Cloud's clock read ahead of the press, never ahead of it", async () => {
    const cloud = vi.fn(async () => Date.now() - 5_000);
    restore();
    restore = keepSessionsIn(memorySessions(cloud));
    warmCloudClock();
    await vi.waitFor(() => expect(cloud).toHaveBeenCalledTimes(1));
    await new Promise((settle) => setTimeout(settle, 0));
    const started = await sessionFor(place);
    expect(cloud).toHaveBeenCalledTimes(1);
    expect(started?.issuedAt).toBeLessThanOrEqual(Date.now() - 4_000);
  });

  it("asks the passkey again once its grant reaches its end", async () => {
    const started = await sessionFor(place);
    expect(started).not.toBeNull();
    const end = started?.expiresAt ?? 0;

    expect(await liveSession(place, end - SERVER_CLOCK_AHEAD_MARGIN_MS - 1)).not.toBeNull();
    expect(await liveSession(place, end - SERVER_CLOCK_AHEAD_MARGIN_MS)).toBeNull();
    expect(sessions.held.size).toBe(0);

    await answerInSession(place, body, "workflow");
    expect(prompt.mock.calls.map(([, purpose]) => purpose)).toEqual(["session", "session"]);
  });

  it("deletes the key on End in every tab, and its key signs the End the Servers check", async () => {
    const session = await sessionFor(place);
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
    expect(await crypto.subtle.verify({ name: "Ed25519" }, key, signature, passkeys.signingInput(end.body, "session"))).toBe(true);
    expect(await liveSession(place)).toBeNull();
  });

  it("drops the session and asks the passkey once when a Server says the session is over", async () => {
    const approval = await answerInSession(place, body, "workflow");
    const send = vi.fn(async (sent: Signed | null) => {
      if (sent?.session !== undefined) throw new Error("the approval expired");
      return "removed";
    });
    const again = vi.fn(async () => answerInSession(null, body, "workflow"));

    expect(await removeInSession(ada, approval, send, again)).toBe("removed");
    expect(send).toHaveBeenCalledTimes(2);
    expect(again).toHaveBeenCalledTimes(1);
    expect(sessions.held.size).toBe(0);
  });

  it("is never used by another person signing in to the same browser", async () => {
    await sessionFor(place);
    const grace = { user: "grace", organization: "acme" };

    expect(await liveSessionIn(grace)).toBeNull();
    await answerInSession({ ...grace, cluster: CLUSTER }, body, "workflow");
    expect(prompt.mock.calls.map(([, purpose]) => purpose)).toEqual(["session", "session"]);
    expect(sessions.held.size).toBe(2);
  });

  it("is dropped when a Deployment says a Server took it as ended or expired, so the next deploy asks", async () => {
    await sessionFor(place);
    expect(await forgetIfSessionOver(ada, "api: create Container failed: Couldn't pull the image.")).toBe(false);
    expect(sessions.held.size).toBe(1);

    expect(await forgetIfSessionOver(ada, "redis: create Container failed: The session that approved this deploy ended. Deploy again.")).toBe(true);
    expect(sessions.held.size).toBe(0);

    await sessionFor(place);
    expect(await forgetIfSessionOver(ada, "api: create Container failed: This approval expired. Deploy again.")).toBe(true);
    expect(prompt.mock.calls.map(([, purpose]) => purpose)).toEqual(["session", "session"]);
  });
});
