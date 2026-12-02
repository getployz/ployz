import type { Client, RuntimeView, Sealing } from "@ployz/sdk";
import { Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { openCloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { recordSealingPublicKey } from "#/modules/sealing/sealing-key.server";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { makePloyzLayer } from "#/modules/runtime/ployz.server";
import { OrganizationRuntimeLive, runtimeRecords } from "#/modules/machines/runtime-records.server";
import {
  runtimeViewFixture,
  machineFixture,
  machineRowFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import { changesOf, fakeRuntimeRows, rowsOfView } from "#/test/runtime-rows-fake";
import { testConfigLayer } from "#/test/config-environment";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { sendsNowhere } from "#/test/store-cloud";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const organizationId = "00000000-0000-4000-8000-000000000c53";
const encryption = makeSecretEncryption("runtime-record-test-encryption-secret");
const pairingSecret = "runtime-record-test-pairing-secret";
const clusterKey = hashEnrollmentToken(pairingSecret);
const publicKey = `${"A".repeat(43)}=`;
const server = "1".repeat(32);
const joiner = "2".repeat(32);

const held: Sealing = { kind: "held", public_key: publicKey };
const awaitsRecovery: Sealing = { kind: "awaits_recovery", public_key: publicKey };
const needsAccess: Sealing = { kind: "needs_access" };

const viewOf = (name: string, sealing: Sealing, others: Record<string, Sealing> = {}): RuntimeView =>
  runtimeViewFixture({
    machines: Object.entries({ [server]: sealing, ...others }).map(([id, state]) => {
      const machine = machineFixture(id, id === server ? name : `joiner-${id.slice(0, 1)}`);
      return machineRowFixture({ machine: { ...machine, runtime: { ...machine.runtime, sealing: state } } });
    }),
  });

const inngest = new Inngest({ id: "runtime-record-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

describe("runtimeRecords", () => {
  let harness: PostgresTestHarness;
  /** Writes `reported` through the names and Sealing records, as the recorder does for Machine rows that changed. */
  const write = (reported: RuntimeView) => harness.runEffect(runtimeRecords.pipe(
    Effect.flatMap(({ records: [names, sealing] }) => (names ?? expect.fail("no names record")).write(organizationId, clusterKey, reported).pipe(
      Effect.andThen((sealing ?? expect.fail("no Sealing record")).write(organizationId, clusterKey, reported)),
    )),
    Effect.provideService(SecretEncryption, encryption),
    Effect.provideService(InngestClient, inngest),
  ));
  const machineName = async () => (await harness.pool.query<{ machine_name: string | null }>(
    "select machine_name from organization_machine where organization_id = $1 and machine_id = $2",
    [organizationId, server],
  )).rows[0]?.machine_name;
  const recordKey = () => harness.runEffect(recordSealingPublicKey(organizationId, clusterKey, publicKey).pipe(
    Effect.provideService(InngestClient, sendsNowhere()),
    Effect.provide(testConfigLayer({ DATABASE_URL: harness.databaseUrl })),
  ));

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
    await Effect.runPromise(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
  }, 60_000);

  afterAll(async () => {
    await harness?.stop();
  });

  beforeEach(async () => {
    send.mockClear();
    await harness.pool.query(`
      truncate table organization cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme');
    `);
    await harness.pool.query(
      `insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
       values ($1, $2, $3, $3)`,
      [organizationId, JSON.stringify(encryption.encrypt(pairingSecret)), server],
    );
    await harness.pool.query(
      `insert into organization_machine (organization_id, machine_id, cluster_key, encrypted_capability, is_dial_entry)
       values ($1, $2, $3, $4, true)`,
      [organizationId, server, clusterKey, encryption.encrypt(`ployz1:cloud:${server}`)],
    );
  });

  it("names the Server and asks to record the key a lone Server holds while Cloud has none", async () => {
    expect(await write(viewOf("web-1", held))).toBe("asked");
    expect(await machineName()).toBe("web-1");
    expect(send).toHaveBeenCalledWith({ name: "sealing-key/ensure.requested", data: { organizationId } });
  });

  it("settles once Cloud recorded the key and every Server holds it", async () => {
    await recordKey();
    expect(await write(viewOf("web-1", held))).toBe("settled");
    expect(await machineName()).toBe("web-1");
    expect(send).not.toHaveBeenCalled();
  });

  it("asks once the founder holds the key, again while the joiner still lacks it, then settles", async () => {
    expect(await write(viewOf("web-1", awaitsRecovery, { [joiner]: needsAccess }))).toBe("settled");
    expect(send).not.toHaveBeenCalled();
    expect(await write(viewOf("web-1", held, { [joiner]: needsAccess }))).toBe("asked");
    expect(send).toHaveBeenCalledTimes(1);
    // The ensure job records the key, and shares it with the joiner later.
    await recordKey();
    expect(await write(viewOf("web-1", held, { [joiner]: needsAccess }))).toBe("asked");
    expect(send).toHaveBeenCalledTimes(2);
    expect(await write(viewOf("web-1", held, { [joiner]: held }))).toBe("settled");
    expect(send).toHaveBeenCalledTimes(2);
  });

  it("keeps the names it wrote and reports asked when the send fails", async () => {
    send.mockRejectedValueOnce(new Error("Inngest unreachable"));
    expect(await write(viewOf("web-1", held))).toBe("asked");
    expect(await machineName()).toBe("web-1");
  });

  it("names 250 Servers, renames only the one renamed, and never names another pairing's", async () => {
    const ids = Array.from({ length: 250 }, (_, index) => `c${index.toString(16).padStart(31, "0")}`);
    await harness.pool.query(
      `insert into organization_machine (organization_id, machine_id, cluster_key, encrypted_capability)
       select $1, id, $2, $3 from unnest($4::text[]) as id`,
      [organizationId, clusterKey, encryption.encrypt("ployz1:cloud:many"), ids],
    );
    const fleet = (renamed: string) => runtimeViewFixture({
      machines: ids.map((id, index) => machineRowFixture({ machine: machineFixture(id, index === 7 ? renamed : `web-${index}`) })),
    });
    const names = async () => new Map((await harness.pool.query<{ machine_id: string; machine_name: string | null }>(
      "select machine_id, machine_name from organization_machine where organization_id = $1", [organizationId],
    )).rows.map((row) => [row.machine_id, row.machine_name]));
    const record = (generation: string, view: RuntimeView) => harness.runEffect(runtimeRecords.pipe(
      Effect.flatMap(({ records: [names] }) => (names ?? expect.fail("no names record")).write(organizationId, generation, view)),
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
    ));
    await record(clusterKey, fleet("web-7"));
    expect((await names()).get(ids[200] ?? "")).toBe("web-200");
    await record(clusterKey, fleet("api-7"));
    expect((await names()).get(ids[7] ?? "")).toBe("api-7");
    expect((await names()).get(ids[8] ?? "")).toBe("web-8");
    await record("another-pairing", fleet("old-7"));
    expect((await names()).get(ids[7] ?? "")).toBe("api-7");
  });

  it("asks from rows the Organization Runtime reads for an operation, with no hub open", async () => {
    const ployz = makePloyzLayer({
      connect: async () => asTestDouble<Client>()({
        close: async () => {},
        runtime: { changes: () => changesOf("entry", [rowsOfView(viewOf("web-1", held))]) },
      }),
      rows: fakeRuntimeRows,
    });
    const ensureRequested = { name: "sealing-key/ensure.requested", data: { organizationId } };
    await harness.runEffect(firstRuntimeRows(organizationId).pipe(
      // The write runs off the read, in the Runtime's own scope, which lives on in production.
      Effect.andThen(Effect.promise(() => vi.waitFor(() => expect(send).toHaveBeenCalledWith(ensureRequested)))),
      Effect.provide(OrganizationRuntimeLive.pipe(Layer.provide(ployz))),
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
    ));
    expect(await machineName()).toBe("web-1");
  });

  describe("a Server the Cluster stopped listing", () => {
    const departed = (reported: RuntimeView) => harness.runEffect(runtimeRecords.pipe(
      Effect.flatMap(({ records: [, , record] }) => (record ?? expect.fail("no departed record")).write(organizationId, clusterKey, reported)),
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
    ));
    const rows = async () => (await harness.pool.query<{ machine_id: string }>(
      "select machine_id from organization_machine where organization_id = $1 order by machine_id",
      [organizationId],
    )).rows.map(({ machine_id }) => machine_id);
    const joined = (minutesAgo: number) => harness.pool.query(
      `insert into organization_machine (organization_id, machine_id, cluster_key, encrypted_capability, updated_at)
       values ($1, $2, $3, $4, now() - $5 * interval '1 minute')`,
      [organizationId, joiner, clusterKey, encryption.encrypt(`ployz1:cloud:${joiner}`), minutesAgo],
    );

    it("loses Cloud's row once its grace passed, as after a removal from an approved device", async () => {
      await joined(10);
      expect(await departed(viewOf("web-1", held))).toBe("settled");
      expect(await rows()).toEqual([server]);
    });

    it("keeps its row while its grace runs, and asks again later", async () => {
      await joined(1);
      expect(await departed(viewOf("web-1", held))).toBe("asked");
      expect(await rows()).toEqual([server, joiner]);
    });

    it("keeps the last Server's row: Cloud lets go of a Cluster only through its own removal", async () => {
      await harness.pool.query("update organization_machine set updated_at = now() - interval '10 minutes'");
      expect(await departed(viewOf("web-1", held, { [joiner]: held }))).toBe("settled");
      await harness.pool.query("delete from organization_machine where machine_id = $1", [joiner]);
      expect(await departed(runtimeViewFixture({ machines: [
        machineRowFixture({ machine: machineFixture(joiner, "joiner") }),
      ] }))).toBe("settled");
      expect(await rows()).toEqual([server]);
    });
  });
});
