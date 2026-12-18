import { testConfigEnvironment } from "#/test/config-environment";
import type { BackfillSealingKeyReport, BackfillSealingKeyRequest, MachineId } from "@ployz/sdk";
import { InngestTestEngine } from "@inngest/test";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { openCloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { createEnsureClusterSealingKey } from "#/modules/sealing/sealing-backfill.inngest";
import { recordSealingPublicKey } from "#/modules/sealing/sealing-key.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { AppConfig } from "#/server/config.server";
import type { Database } from "#/server/database.server";
import { makeInngestEffectRunner, type runInngestEffect } from "#/modules/inngest/run.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";
import { withRows } from "#/test/organization-runtime";

const organizationId = "00000000-0000-4000-8000-000000000c01";
const encryption = makeSecretEncryption("sealing-backfill-test-encryption-secret");
const pairingSecret = "sealing-backfill-test-pairing-secret";
const clusterKey = hashEnrollmentToken(pairingSecret);
const machine = (digit: string) => digit.repeat(32) as MachineId;
const sealingKey = (letter: string) => `${letter.repeat(43)}=`;
const inngest = new Inngest({ id: "sealing-backfill-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

describe("ensure-cluster-sealing-key", () => {
  let harness: PostgresTestHarness;
  let reports: BackfillSealingKeyReport[] | null;
  let unreachable: boolean;
  const requests: BackfillSealingKeyRequest[] = [];

  const runEffect = makeInngestEffectRunner(<A, E>(
    operation: Effect.Effect<A, E, Database | AppConfig | SecretEncryption | OrganizationRuntime | InngestClient>,
  ) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    return harness.runEffect(operation.pipe(
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: () => Effect.succeed(unreachable
          ? { status: "unreachable" as const, error: null }
          : reports === null
          ? { status: "no_connection" as const }
          : { status: "connected" as const, connected: asTestDouble<PloyzSession>()({
            backfillSealingKey: (request: BackfillSealingKeyRequest) => Effect.sync(() => {
              requests.push(request);
              const report = reports?.shift();
              if (report === undefined) throw new Error("The Cluster was asked for one backfill too many.");
              return report;
            }),
          }) }),
      })),
      Effect.provide(config),
    ));
  }) as typeof runInngestEffect;

  const ensure = () => new InngestTestEngine({
    function: createEnsureClusterSealingKey(new Inngest({ id: "test" }), runEffect),
    events: [{ name: "sealing-key/ensure.requested", data: { organizationId } }],
  }).execute();
  const pair = () => harness.pool.query(
    `insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
     values ($1, $2, $3, $3)`,
    [organizationId, JSON.stringify(encryption.encrypt(pairingSecret)), machine("1")],
  );
  const recordedKeys = async () => (await harness.pool.query(
    "select public_key from cluster_sealing_key where organization_id = $1 and cluster_key = $2",
    [organizationId, clusterKey],
  )).rows.map(({ public_key }) => public_key as string);
  const sentEvents = (output: Awaited<ReturnType<typeof ensure>>) =>
    vi.mocked(output.ctx.step.sendEvent).mock.calls.length + send.mock.calls.length;

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
    await harness.runEffect(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
  }, 60_000);

  afterAll(async () => {
    vi.restoreAllMocks();
    await harness?.stop();
  });

  beforeEach(async () => {
    reports = [];
    unreachable = false;
    requests.length = 0;
    send.mockClear();
    await harness.pool.query(`
      truncate table organization cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme', 'acme');
    `);
    await pair();
  });

  describe("the Sealing public key recorder", () => {
    it("keeps the first row when a later key differs", async () => {
      await runEffect(recordSealingPublicKey(organizationId, clusterKey, sealingKey("A")));
      await runEffect(recordSealingPublicKey(organizationId, clusterKey, sealingKey("B")));

      expect(await recordedKeys()).toEqual([sealingKey("A")]);
    });
  });

  describe("report handling", () => {
    it("records a distributed key and passes it as expected next time", async () => {
      reports = [{
        result: "distributed",
        public_key: sealingKey("A"),
        machines: [
          { machine: machine("1"), result: "held" },
          { machine: machine("2"), result: "failed", error: { code: "internal", message: "disk full", details: null } },
        ],
      }];

      const output = await ensure();
      reports = [{ result: "distributed", public_key: sealingKey("A"), machines: [] }];
      await ensure();

      expect(output.result).toEqual({ organizationId, result: "distributed", awaitsOperator: false });
      expect(await recordedKeys()).toEqual([sealingKey("A")]);
      expect(requests).toEqual([{ expected: null }, { expected: sealingKey("A") }]);
    });

    it("records no distributed key that another Organization's Cluster recorded, and stops", async () => {
      const other = "00000000-0000-4000-8000-0000000089bb";
      await harness.pool.query("insert into organization (id, name, slug) values ($1, 'Owner', 'backfill-owner')", [other]);
      await harness.pool.query("insert into sealing_key_owner (public_key, organization_id) values ($1, $2)", [sealingKey("A"), other]);
      reports = [{ result: "distributed", public_key: sealingKey("A"), machines: [] }];

      const output = await ensure();

      expect(output.result).toEqual({ organizationId, result: "distributed", awaitsOperator: false });
      expect(await recordedKeys()).toEqual([]);
    });

    it.each<BackfillSealingKeyReport>([
      { result: "conflicting", keys: [sealingKey("A"), sealingKey("B")] },
    ])("logs $result and stops without recording anything", async (report) => {
      reports = [report];

      const output = await ensure();

      expect(output.result).toEqual({ organizationId, result: report.result, awaitsOperator: false });
      expect(requests).toHaveLength(1);
      expect(await recordedKeys()).toEqual([]);
    });

    it.each<BackfillSealingKeyReport>([
      { result: "awaits_recovery", machine: machine("3") },
      { result: "none_held" },
    ])("stops for the operator on $result with one backfill, asking for no key and sending nothing", async (report) => {
      reports = [report];

      const output = await ensure();

      expect(output.error).toBeUndefined();
      expect(output.result).toEqual({ organizationId, result: report.result, awaitsOperator: true });
      expect(requests).toEqual([{ expected: null }]);
      expect(sentEvents(output)).toBe(0);
      expect(await recordedKeys()).toEqual([]);
    });

    it("stops for the operator on no_holder with one backfill", async () => {
      await runEffect(recordSealingPublicKey(organizationId, clusterKey, sealingKey("A")));
      reports = [{ result: "no_holder", expected: sealingKey("A") }];

      const output = await ensure();

      expect(output.error).toBeUndefined();
      expect(output.result).toEqual({ organizationId, result: "no_holder", awaitsOperator: true });
      expect(requests).toEqual([{ expected: sealingKey("A") }]);
      expect(sentEvents(output)).toBe(0);
    });

    it("expects the Organization's Sealing Key for a Cluster that reported none", async () => {
      await harness.pool.query(
        "insert into organization_sealing_key (organization_id, public_key) values ($1, $2)",
        [organizationId, sealingKey("A")],
      );
      reports = [{ result: "no_holder", expected: sealingKey("A") }];

      const output = await ensure();

      expect(output.result).toEqual({ organizationId, result: "no_holder", awaitsOperator: true });
      expect(requests).toEqual([{ expected: sealingKey("A") }]);
    });
  });

  it("skips an Organization without a founded Cluster", async () => {
    await harness.pool.query("delete from organization_pairing");

    expect((await ensure()).result).toEqual({ organizationId, skipped: true });
    expect(requests).toEqual([]);
  });

  it("skips when no Cluster answers for the Organization", async () => {
    reports = null;

    expect((await ensure()).result).toEqual({ organizationId, skipped: true });
  });

  it("fails the step, so Inngest retries it, when the Cluster cannot be reached", async () => {
    unreachable = true;

    expect((await ensure()).error).toBeDefined();
  });
});
