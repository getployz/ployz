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

  it("sends an plain Docker Volume as a delete, so its labels and paths stay on the Server", () => {
    const volume = volumeFixture("machine-a", "pgdata");
    expect(rowOpsForBrowser([{ op: "put", kind: "volume", row: volume }], derived)).toEqual([{ op: "del", kind: "volume", key: "machine-a/pgdata" }]);
  });

  it("keeps a Server whose entry hasn't probed it as unheard, not as answering", () => {
    const { heard: _, ...unprobed } = machineRowFixture({ machine: machineFixture("m1", "edge-1") });
    const [op] = rowOpsForBrowser([{ op: "put", kind: "machine", row: unprobed }], derived);
    expect(op).toMatchObject({ row: { heard: null } });
  });
});
