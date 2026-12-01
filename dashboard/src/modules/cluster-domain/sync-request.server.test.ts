import { Effect } from "effect";
import { Inngest } from "inngest";
import { beforeEach, expect, it, vi } from "vitest";
import { clusterDomainSyncHook } from "#/modules/cluster-domain/sync-request.server";
import { InngestClient } from "#/modules/inngest/client";
import type { RuntimeRow, RuntimeRowOp } from "#/modules/runtime/runtime.collection";
import { containerRow, containerRowOf } from "#/test/runtime-rows-seed";

const inngest = new Inngest({ id: "cluster-domain-sync-hook-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
beforeEach(() => { send.mockClear(); });

const ingress = (...machines: string[]) =>
  new Map<string, RuntimeRow>(machines.map((machine) => {
    const row = containerRowOf(containerRow(`ingress-${machine}`, machine, "ployz-system/ingress"));
    return [`container:${row.key}`, row];
  }));

it("asks for a Cluster Domain sync each time the Machines running the Ingress Proxy change", async () => {
  const hook = clusterDomainSyncHook((request) => void Effect.runFork(request.pipe(Effect.provideService(InngestClient, inngest))))("org-1");
  const containerOp: RuntimeRowOp[] = [{ op: "del", kind: "container", key: "gone" }];
  const machineOp: RuntimeRowOp[] = [{ op: "del", kind: "machine", key: "m3" }];

  hook(ingress("m1", "m2"), containerOp);
  hook(ingress("m2", "m1"), containerOp);
  hook(ingress("m2"), containerOp);
  hook(ingress("m2"), containerOp);
  hook(ingress("m1", "m2"), machineOp);
  hook(ingress("m1", "m2"), containerOp);

  await vi.waitFor(() => expect(send).toHaveBeenCalledTimes(2));
  expect(send).toHaveBeenCalledWith({ name: "cluster-domain/sync.requested", data: { organizationId: "org-1" } });
});

it("asks for a sync when the first Ingress Proxy starts in a Cluster that had no Containers at ready", async () => {
  const hook = clusterDomainSyncHook((request) => void Effect.runFork(request.pipe(Effect.provideService(InngestClient, inngest))))("org-1");
  hook(new Map(), [{ op: "del", kind: "machine", key: "m3" }]);
  hook(ingress("m1"), [{ op: "del", kind: "container", key: "gone" }]);
  await vi.waitFor(() => expect(send).toHaveBeenCalledTimes(1));
});
