import type { MachineRow, RowOp, ServiceObservation } from "@ployz/sdk";
import { FOURS, NORMAL, ONES, TWOS } from "#/modules/metrics/metrics.verify-fixture";
import { requirements } from "#/modules/runtime/daemon-compat";
import { applyBrowserOps, rowOpsForBrowser } from "#/modules/runtime/runtime-row-projection";
import type { RuntimeRow } from "#/modules/runtime/runtime.collection";
import { containerFixture, machineFixture, machineRowFixture, resolvedServiceSpecFixture } from "#/modules/runtime/runtime-rows.test-fixture";

const POOL = { storage: { state: "pool", size_bytes: 200e9, used_bytes: 20e9, free_bytes: 180e9 }, observed_at_unix_seconds: 0 } as const;

const machine = (id: string, name: string, membership: string, daemonVersion: string, capabilities: string[], region?: string, labels: Record<string, string> = {}) =>
  machineRowFixture({
    membership,
    machine: machineFixture(id, name, {
      labels: region === undefined ? labels : { region, ...labels },
      runtime: { ...machineFixture(id, name).runtime, daemon_version: daemonVersion, capabilities, storage: POOL },
    }),
  });

/** Named like the metrics fixture's Services, so each row on a Server page reads that Service's canned history. */
const service = (name: string, machineIds: readonly string[], namespace = "shop-production"): ServiceObservation["containers"] =>
  machineIds.map((machineId, index) => {
    const container = containerFixture(machineId, `${name}-${index + 1}`);
    return { ...container, namespace, resolved_spec: { ...container.resolved_spec, name, service_id: resolvedServiceSpecFixture().service_id } };
  });

const project = (ops: RowOp[]): RuntimeRow[] => {
  const rows = new Map<string, RuntimeRow>();
  applyBrowserOps(rows, rowOpsForBrowser(ops, () => ({ effective_build_concurrency: {}, joined_at: {} })));
  return [...rows.values()];
};

const BOATS = ["b0a70000000000000000000000000001", "b0a70000000000000000000000000002", "b0a70000000000000000000000000003"];

export const verifyKinRuntimeRows = (): RuntimeRow[] => {
  const live = [requirements.liveLogs.capability];
  const ops: RowOp[] = [
    machine(NORMAL, "np1-vm-1", "up", "0.3.0", live, "eu"),
    machine(ONES, "np1-vm-2", "up", "0.3.0", live, "eu"),
    machine(TWOS, "np1-vm-3", "up", "0.3.0", live, "eu"),
    machine(FOURS, "db-1", "up", "0.3.0", live, "eu", { disk: "nvme" }),
    ...BOATS.map((id, index) => machine(id, `boat-${index + 1}`, "up", "0.3.0", live, "eu", { pool: "boat", ...(index === 2 && { spot: "true" }) })),
  ].map((row) => ({ op: "put", kind: "machine", row }));
  for (const container of [
    ...service("kin-web", [ONES, TWOS], "kin-production"),
    ...service("kin-queue", [NORMAL, TWOS], "kin-production"),
    ...service("postsell-mysql", [NORMAL], "kin-production"),
  ]) ops.push({ op: "put", kind: "container", row: container });
  return project(ops);
};

const wedged = (row: MachineRow): MachineRow => ({
  ...row,
  machine: {
    ...row.machine,
    runtime: { ...row.machine.runtime, health: { storage: { state: "wedged", since_unix_seconds: Math.floor(Date.now() / 1000) - 42 * 60, command: "zfs list" } } },
  },
});

/** A small build box with no swap, a pending reboot and a few public ports. */
const posture = (row: MachineRow): MachineRow => ({
  ...row,
  machine: {
    ...row.machine,
    runtime: {
      ...row.machine.runtime,
      memory_total_bytes: 2_000_000_000,
      host_posture: {
        swap_total_bytes: 0,
        swap_free_bytes: 0,
        reboot_required: true,
        automatic_updates: true,
        ssh_password_auth: false,
        public_listeners: [{ protocol: "tcp", port: 22 }, { protocol: "tcp", port: 80 }, { protocol: "tcp", port: 443 }, { protocol: "udp", port: 51820 }],
      },
    },
  },
});

export const verifyRuntimeMachineRows = () => [
  posture(machine(NORMAL, "fra-1", "up", "0.3.0", [requirements.liveLogs.capability], "fra")),
  machine(ONES, "fra-2", "down", "0.3.0", [requirements.liveLogs.capability], "fra"),
  machine(TWOS, "syd-1", "up", "0.2.4", [requirements.liveLogs.capability], "syd"),
  wedged(machine(FOURS, "ams-1", "up", "0.3.0", [requirements.liveLogs.capability])),
];

export const verifyRuntimeRows = (): RuntimeRow[] => {
  const ops: RowOp[] = verifyRuntimeMachineRows().map((row) => ({ op: "put", kind: "machine", row }));
  for (const container of [
    ...service("api", [NORMAL, TWOS]),
    ...service("cron", [NORMAL]),
    ...service("postgres", [NORMAL, ONES]),
    ...service("redis", [NORMAL]),
    ...service("web", [NORMAL, ONES]),
    ...service("worker", [NORMAL]),
  ]) ops.push({ op: "put", kind: "container", row: container });
  return project(ops);
};

