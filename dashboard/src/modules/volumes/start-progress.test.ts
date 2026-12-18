import { expect, it, vi } from "vitest";
import { confirmThenRecord, type StartProgress } from "#/modules/volumes/start-progress";

it("resends the same signed confirmation after a lost reply, prompting once and recording once", async () => {
  const progress: StartProgress<string> = { approval: null, taken: false };
  let signed = 0;
  const sign = vi.fn(async () => `approval-${++signed}`);
  const confirm = vi.fn().mockRejectedValueOnce(new Error("Your servers didn't answer.")).mockResolvedValue(undefined);
  const record = vi.fn().mockRejectedValueOnce(new Error("Couldn't reach Ployz Cloud.")).mockResolvedValue({ written: "failed_over" });
  const steps = { sign, confirm, record };
  await expect(confirmThenRecord(progress, steps)).rejects.toThrow("didn't answer");
  await expect(confirmThenRecord(progress, steps)).rejects.toThrow("Ployz Cloud");
  await expect(confirmThenRecord(progress, steps)).resolves.toEqual({ written: "failed_over" });
  expect(sign).toHaveBeenCalledTimes(1);
  expect(confirm.mock.calls).toEqual([["approval-1"], ["approval-1"]]);
  expect(record.mock.calls).toEqual([["approval-1"], ["approval-1"]]);
});

it("asks again once an approval no Server took has expired, and never after one took it", async () => {
  const sign = vi.fn().mockResolvedValueOnce("approval-1").mockResolvedValueOnce("approval-2");
  const confirm = vi.fn().mockResolvedValue(undefined);
  const record = vi.fn().mockRejectedValueOnce(new Error("Couldn't reach Ployz Cloud.")).mockResolvedValue({ written: "failed_over" });
  const untaken: StartProgress<string> = { approval: "approval-0", taken: false, expiresAt: Date.now() - 1 };
  await expect(confirmThenRecord(untaken, { sign, confirm, record })).rejects.toThrow("Ployz Cloud");
  expect(confirm.mock.calls).toEqual([["approval-1"]]);
  untaken.expiresAt = Date.now() - 1;
  await expect(confirmThenRecord(untaken, { sign, confirm, record })).resolves.toEqual({ written: "failed_over" });
  expect(sign).toHaveBeenCalledTimes(1);
  expect(record.mock.calls).toEqual([["approval-1"], ["approval-1"]]);
});
