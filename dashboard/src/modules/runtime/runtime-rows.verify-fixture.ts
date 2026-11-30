import type { RowOp, ServiceObservation } from "@ployz/sdk";
import { FOURS, NORMAL, ONES, TWOS } from "#/modules/metrics/metrics.verify-fixture";
import { requirements } from "#/modules/runtime/daemon-compat";
import { applyBrowserOps, rowOpsForBrowser } from "#/modules/runtime/runtime-row-projection";
import type { RuntimeRow } from "#/modules/runtime/runtime.collection";
import { containerFixture, machineFixture, machineRowFixture, resolvedServiceSpecFixture } from "#/modules/runtime/runtime-rows.test-fixture";

const machine = (id: string, name: string, membership: string, daemonVersion: string, capabilities: string[], region?: string) =>
  machineRowFixture({
    membership,
    machine: machineFixture(id, name, {
      labels: region === undefined ? {} : { region },
      runtime: { ...machineFixture(id, name).runtime, daemon_version: daemonVersion, capabilities },
    }),
  });

const NAMESPACE = "shop-production";

/** Named like the metrics fixture's Services, so each row on a Server page reads that Service's canned history. */
const service = (name: string, machineIds: readonly string[]): ServiceObservation["containers"] =>
  machineIds.map((machineId, index) => {
    const container = containerFixture(machineId, `${name}-${index + 1}`);
    return { ...container, namespace: NAMESPACE, resolved_spec: { ...container.resolved_spec, name, service_id: resolvedServiceSpecFixture().service_id } };
  });

/** The browser rows `FAKE_SERVERS` shows: four Servers, one down and one on an older Ployz, and six Services. */
export const verifyRuntimeRows = (): RuntimeRow[] => {
  const ops: RowOp[] = [
    machine(NORMAL, "fra-1", "up", "0.3.0", [requirements.liveLogs.capability], "fra"),
    machine(ONES, "fra-2", "down", "0.3.0", [requirements.liveLogs.capability], "fra"),
    machine(TWOS, "syd-1", "up", "0.2.4", [requirements.liveLogs.capability], "syd"),
    machine(FOURS, "ams-1", "up", "0.3.0", [requirements.liveLogs.capability]),
  ].map((row) => ({ op: "put", kind: "machine", row }));
  for (const container of [
    ...service("api", [NORMAL, TWOS]),
    ...service("cron", [NORMAL]),
    ...service("postgres", [NORMAL, ONES]),
    ...service("redis", [NORMAL]),
    ...service("web", [NORMAL, ONES]),
    ...service("worker", [NORMAL]),
  ]) ops.push({ op: "put", kind: "container", row: container });
  const rows = new Map<string, RuntimeRow>();
  applyBrowserOps(rows, rowOpsForBrowser(ops, () => ({ effective_build_concurrency: {}, joined_at: {} })));
  return [...rows.values()];
};
