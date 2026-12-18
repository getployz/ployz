import { QueryClient } from "@tanstack/react-query";
import type { MachineId, VolumeBirth } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { approvedTrashInto } from "#/modules/trash/trash-approval";
import { approvedBackupRestore, approvedRestore } from "#/modules/volumes/restore";

const here = "1".repeat(32) as MachineId;
const elsewhere = "2".repeat(32) as MachineId;
const staged: VolumeBirth = { namespace: "shop-production", name: "pg-data-2", made_at: 1_000, nonce: "a".repeat(32), restored: true, first_on: here };

/** No cluster answers here, so a restore that gets past its birth check stops at reading it, before any prompt. */
const reads = (queryClient: QueryClient) => queryClient.getQueryCache().getAll().length;

const sign = {
  snapshot: (queryClient: QueryClient, birth: VolumeBirth) => approvedRestore(queryClient, "acme", null, {
    namespace: "shop-production", machine: here, source: "shop-production_vol-1", sourceBirth: null, into: "shop-production_vol-2", birth,
    point: { guid: "1", takenAtSeconds: 1 },
  }),
  backup: (queryClient: QueryClient, birth: VolumeBirth) => approvedBackupRestore(queryClient, "acme",
    { namespace: "shop-production", source: "shop-production_vol-1", into: "shop-production_vol-2", birth }, here,
    { origin: "o", manifest: "m", record: "r", guid: "1", snappedAt: 1_000 }),
  trash: (queryClient: QueryClient, birth: VolumeBirth) => approvedTrashInto(queryClient, "acme",
    { machine: here, id: "t", namespace: "shop-production", into: "shop-production_vol-2", birth }),
};

describe.each(Object.entries(sign))("a %s restore", (_, approve) => {
  it.each([
    ["names no first Server", { ...staged, first_on: undefined }],
    ["begins on another Server", { ...staged, first_on: elsewhere }],
    ["isn't marked restored", { ...staged, restored: undefined }],
    ["adopts old data", { ...staged, adopts: here }],
  ])("refuses a staged birth that %s before reading the cluster", async (_, birth) => {
    const queryClient = new QueryClient();
    await expect(approve(queryClient, birth)).rejects.toThrow("wasn't staged to land on that server");
    expect(reads(queryClient)).toBe(0);
  });

  it("goes on to sign a restore birth first on its own Server", async () => {
    const queryClient = new QueryClient();
    await expect(approve(queryClient, staged)).rejects.toThrow("Couldn't read your cluster");
    expect(reads(queryClient)).toBe(1);
  });
});
