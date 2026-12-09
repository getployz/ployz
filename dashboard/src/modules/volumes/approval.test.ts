import { expect, it, vi } from "vitest";
import { approved } from "#/modules/passkeys/browser-session.test-fixture";
import { type Kept, sendApproved } from "#/modules/volumes/approval";

const HOUR = 3_600_000;

function asked(expiresIn = HOUR) {
  let prompts = 0;
  return vi.fn(async () => ({ approval: approved(`approval-${++prompts}`), expiresAt: Date.now() + expiresIn }));
}

it("resends the same approval after a failed send, asking the person once", async () => {
  const kept: Kept<string> = { held: null };
  const approve = asked();
  const send = vi.fn().mockRejectedValueOnce(new Error("Your servers didn't answer.")).mockResolvedValue("removed");
  await expect(sendApproved(kept, "mirror-1", { approve, send })).rejects.toThrow("didn't answer");
  await expect(sendApproved(kept, "mirror-1", { approve, send })).resolves.toBe("removed");
  expect(approve).toHaveBeenCalledTimes(1);
  expect(send.mock.calls.map(([approval]) => approval)).toEqual(["approval-1", "approval-1"]);
});

it("asks again for something else, and once the approval expired", async () => {
  const kept: Kept<string> = { held: null };
  const approve = asked(-1);
  const send = vi.fn().mockRejectedValue(new Error("Your servers didn't answer."));
  await expect(sendApproved(kept, "mirror-1", { approve, send })).rejects.toThrow();
  await expect(sendApproved(kept, "mirror-1", { approve, send })).rejects.toThrow();
  expect(send.mock.calls.map(([approval]) => approval)).toEqual(["approval-1", "approval-2"]);

  const lasting = asked();
  const other: Kept<string> = { held: null };
  await expect(sendApproved(other, "mirror-1", { approve: lasting, send })).rejects.toThrow();
  await expect(sendApproved(other, "mirror-2", { approve: lasting, send })).rejects.toThrow();
  expect(lasting).toHaveBeenCalledTimes(2);
});

it("keeps nothing when the person backs out, so nothing is sent", async () => {
  const kept: Kept<string> = { held: null };
  const send = vi.fn();
  await expect(sendApproved(kept, "mirror-1", { approve: () => Promise.reject(new Error("cancelled")), send })).rejects.toThrow("cancelled");
  expect(kept.held).toBeNull();
  expect(send).not.toHaveBeenCalled();
});
