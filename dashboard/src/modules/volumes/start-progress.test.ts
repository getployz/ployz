import { expect, it, vi } from "vitest";
import { confirmThenRecord, type StartProgress } from "#/modules/volumes/start-progress";

it("resends the same signed confirmation after a lost reply, prompting once and recording once", async () => {
  const progress: StartProgress = { approval: null, taken: false };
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
