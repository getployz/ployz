import type { MachineHealth, MachineRuntime } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { rowOpsForBrowser } from "#/modules/runtime/runtime-row-projection";
import { containerFixture, machineFixture, machineRowFixture, volumeFixture } from "#/modules/runtime/runtime-rows.test-fixture";

const derived = () => ({ effective_build_concurrency: {}, joined_at: {} });

describe("rowOpsForBrowser", () => {
  // Catches a Container's plaintext environment, or any spec field, reaching a browser tab.
  it("sends a Container's observation and published hostnames, never its spec", () => {
    const secret = "postgres://runtime-secret@example.test/app";
    const container = containerFixture("machine-a", "ctr-1");
    container.resolved_spec.container.environment = { DATABASE_URL: secret };
    container.resolved_spec.ports = [{ mode: "ingress", hostname: "api.example.test", container_port: 80 } as (typeof container.resolved_spec.ports)[number]];

    const [op] = rowOpsForBrowser([{ op: "put", kind: "container", row: container }], derived);
    const sent = JSON.stringify(op);

    expect(op).toMatchObject({ op: "put", kind: "container", key: "ctr-1", row: { machineId: "machine-a", published: ["api.example.test"] } });
    expect(sent).not.toContain(secret);
    expect(sent).not.toContain("resolved_spec");
    expect(sent).not.toContain('"environment"');
  });

  it("marks a running copy its proxies send nothing to, and never one whose Server doesn't say", () => {
    const unrouted = (over: Partial<ReturnType<typeof containerFixture>>) => {
      const [op] = rowOpsForBrowser([{ op: "put", kind: "container", row: { ...containerFixture("machine-a", "ctr-1"), ...over } }], derived);
      return op?.op === "put" && op.kind === "container" ? op.row.runtime?.unrouted ?? false : "not a container put";
    };
    const runtime = { state: "running", health: "healthy" } as const;
    expect(unrouted({ runtime, rotation: { held: "run-1" } })).toBe(true);
    expect(unrouted({ runtime, rotation: "in" })).toBe(false);
    expect(unrouted({ runtime, rotation: undefined })).toBe(false);
    expect(unrouted({ runtime, rotation: { held: "run-1" }, namespace: "ployz-system" })).toBe(false);
  });

  it("sends an plain Docker Volume as a delete, so its labels and paths stay on the Server", () => {
    const volume = volumeFixture("machine-a", "pgdata");
    expect(rowOpsForBrowser([{ op: "put", kind: "volume", row: volume }], derived)).toEqual([{ op: "del", kind: "volume", key: "machine-a/pgdata" }]);
  });

  it("keeps a Server whose entry hasn't probed it as unheard, not as answering", () => {
    const { heard: _, ...unprobed } = machineRowFixture({ machine: machineFixture("m1", "edge-1") });
    const [op] = rowOpsForBrowser([{ op: "put", kind: "machine", row: unprobed }], derived);
    expect(op).toMatchObject({ row: { heard: null } });
  });

  it("reads a Server's storage as degraded only while a call hangs, and never sends the hung command", () => {
    const since_unix_seconds = 1_765_000_000;
    const degraded = (health: MachineHealth | undefined) => {
      const machine = machineFixture("m1", "edge-1");
      const row = machineRowFixture({ machine: { ...machine, runtime: { ...machine.runtime, ...(health !== undefined && { health }) } } });
      const [op] = rowOpsForBrowser([{ op: "put", kind: "machine", row }], derived);
      expect(JSON.stringify(op)).not.toContain("zfs list -H");
      return op?.op === "put" && op.kind === "machine" ? op.row.degraded : "not a machine put";
    };
    expect(degraded({ storage: { state: "wedged", since_unix_seconds, command: "zfs list -H" } })).toEqual({ subsystem: "storage", sinceMs: since_unix_seconds * 1000 });
    expect(degraded({ storage: { state: "stuck_in_kernel", since_unix_seconds, command: "zfs list -H" } })).toEqual({ subsystem: "storage", sinceMs: since_unix_seconds * 1000 });
    expect(degraded({ storage: { state: "ok" } })).toBeNull();
    expect(degraded({ storage: { state: "unrecognized" } })).toBeNull();
    expect(degraded({})).toBeNull();
    expect(degraded(undefined)).toBeNull();
  });

  it("sends a Server's host posture with unread facts as null", () => {
    const posture = (host_posture: MachineRuntime["host_posture"]) => {
      const machine = machineFixture("m1", "edge-1");
      const row = machineRowFixture({ machine: { ...machine, runtime: { ...machine.runtime, memory_total_bytes: 2e9, ...(host_posture !== undefined && { host_posture }) } } });
      const [op] = rowOpsForBrowser([{ op: "put", kind: "machine", row }], derived);
      return op?.op === "put" && op.kind === "machine" ? op.row.hostPosture : "not a machine put";
    };
    expect(posture({ swap_total_bytes: 0, public_listeners: [{ protocol: "tcp", port: 22 }] })).toEqual({
      memoryTotalBytes: 2e9,
      swapTotalBytes: 0,
      swapFreeBytes: null,
      rebootRequired: null,
      automaticUpdates: null,
      sshPasswordAuth: null,
      publicListeners: [{ protocol: "tcp", port: 22 }],
    });
    expect(posture(undefined)).toBeNull();
  });
});
