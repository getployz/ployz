import { afterEach, expect, it, vi } from "vitest";
import { hostIdentityStep, identityAsk, identityStep } from "./identity-step";
import { passkeyPrompt, statementChallenge } from "./passkey-statement";

let unhost = () => {};
afterEach(() => unhost());

const again = { message: "Your passkey didn't answer. Try again.", passkey: "unanswered" } as const;
const cancelled = () => new Error("cancelled");

it("waits for the card, keeps it open for another try, and answers once the prompt does", async () => {
  unhost = hostIdentityStep();
  let prompts = 0;
  const answer = identityStep(async () => {
    prompts += 1;
    if (prompts === 1) throw new Error("no answer");
    return "signed";
  }, () => again, cancelled);

  expect(prompts).toBe(0);
  expect(await identityAsk.current()?.attempt()).toEqual(again);
  expect(identityAsk.current()).not.toBeNull();
  expect(await identityAsk.current()?.attempt()).toBeNull();
  expect(await answer).toBe("signed");
  expect(identityAsk.current()).toBeNull();
});

it("rejects with the caller's cancellation when the person backs out, without prompting", async () => {
  unhost = hostIdentityStep();
  let prompts = 0;
  const answer = identityStep(async () => { prompts += 1; }, () => again, cancelled);
  identityAsk.current()?.cancel();
  await expect(answer).rejects.toThrow("cancelled");
  expect(prompts).toBe(0);
});

it("rejects with a failure no second try can pass", async () => {
  unhost = hostIdentityStep();
  const answer = identityStep(async () => { throw new Error("unsupported"); }, () => null, cancelled);
  await identityAsk.current()?.attempt();
  await expect(answer).rejects.toThrow("unsupported");
  expect(identityAsk.current()).toBeNull();
});

it("opens a direct prompt from the press itself, with no card in front of it", async () => {
  unhost = hostIdentityStep();
  const rawId = new Uint8Array([1, 2, 3]).buffer;
  const bytes = new Uint8Array([4]).buffer;
  const get = vi.fn(async () => ({ rawId, response: { authenticatorData: bytes, clientDataJSON: bytes, signature: bytes } }));
  vi.stubGlobal("navigator", { credentials: { get } });
  vi.stubGlobal("location", { hostname: "localhost" });
  try {
    const assertion = await passkeyPrompt(await statementChallenge("{}", "workflow"));
    expect(get).toHaveBeenCalledTimes(1);
    expect(identityAsk.current()).toBeNull();
    expect(assertion).toBeDefined();
  } finally {
    vi.unstubAllGlobals();
  }
});
