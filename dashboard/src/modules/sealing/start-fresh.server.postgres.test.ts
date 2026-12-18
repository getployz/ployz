import { randomUUID } from "node:crypto";
import { testConfigEnvironment } from "#/test/config-environment";
import type { BackfillSealingKeyReport, BackfillSealingKeyRequest, ConfigCommand, MachineId, RuntimeView } from "@ployz/sdk";
import { ConfigProvider, Effect, Layer, Result } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { CloudStore, openCloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { readStartFresh, startFresh } from "#/modules/sealing/start-fresh.server";
import { AppConfig } from "#/server/config.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { withRows } from "#/test/organization-runtime";
import { sealedSecret } from "#/test/sealed-secret";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const organizationId = "00000000-0000-4000-8000-000000000f51";
const ownerId = "00000000-0000-4000-8000-000000000f52";
const memberId = "00000000-0000-4000-8000-000000000f53";
const encryption = makeSecretEncryption("start-fresh-test-encryption-secret");
const pairingSecret = "start-fresh-test-pairing-secret";
const clusterKey = hashEnrollmentToken(pairingSecret);
const machine = (digit: string) => digit.repeat(32) as MachineId;
const sealingKey = (letter: string) => `${letter.repeat(43)}=`;
const backup = Buffer.concat([Buffer.from([1]), Buffer.alloc(76, 2)]).toString("base64");
const inngest = new Inngest({ id: "start-fresh-test" });
vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

type Sealing = { kind: "held"; public_key: string } | { kind: "awaits_recovery"; public_key: string } | { kind: "needs_access" };

describe("Start fresh", () => {
  let harness: PostgresTestHarness;
  let store: CloudStore["Service"];
  let sealings: Sealing[];
  let reports: BackfillSealingKeyReport[];
  const requests: BackfillSealingKeyRequest[] = [];

  const run = <A, E>(operation: Effect.Effect<A, E, never>) => harness.runEffect(Effect.result(operation));
  const provide = <A, E, R>(operation: Effect.Effect<A, E, R>) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    const session = asTestDouble<PloyzSession>()({
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        machines: sealings.map((sealing, index) => ({ machine: { id: machine(String(index + 1)), runtime: { sealing } } })),
      })),
      backfillSealingKey: (request: BackfillSealingKeyRequest) => Effect.sync(() => {
        requests.push(request);
        const report = reports.shift();
        if (report === undefined) throw new Error("The Cluster was asked for one backfill too many.");
        return report;
      }),
    });
    return operation.pipe(
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
      Effect.provideService(CloudStore, store),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: () => Effect.succeed({ status: "connected" as const, connected: session }),
      })),
      Effect.provide(config),
    ) as Effect.Effect<A, E, never>;
  };
  const rows = async (table: string) => (await harness.pool.query(
    `select * from ${table} where organization_id = $1`, [organizationId],
  )).rows;
  const stored = async () => ({
    organization: (await rows("organization_sealing_key")).map(({ public_key, recovery_blob }) => ({ public_key, recovery_blob })),
    cluster: (await rows("cluster_sealing_key")).map(({ public_key }) => public_key as string),
    generators: (await rows("cluster_sealing_key_generator")).map(({ machine_id }) => machine_id as string),
  });

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
    const opened = await harness.runEffect(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
    store = { open: Effect.succeed(opened) };
  }, 60_000);

  afterAll(async () => {
    vi.restoreAllMocks();
    await harness?.stop();
  });

  beforeEach(async () => {
    sealings = [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "awaits_recovery", public_key: sealingKey("A") }];
    reports = [];
    requests.length = 0;
    await harness.pool.query(`
      truncate table organization, "user" cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme Inc', 'acme');
      insert into "user" (id, email, name) values ('${ownerId}', 'owner@example.com', 'Owner'), ('${memberId}', 'member@example.com', 'Member');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${ownerId}', 'owner', now()),
        (gen_random_uuid(), '${organizationId}', '${memberId}', 'member', now());
    `);
    await harness.pool.query(
      `insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
       values ($1, $2, $3, $3)`,
      [organizationId, JSON.stringify(encryption.encrypt(pairingSecret)), machine("1")],
    );
    await harness.pool.query(
      "insert into organization_sealing_key (organization_id, public_key, recovery_blob) values ($1, $2, $3)",
      [organizationId, sealingKey("A"), backup],
    );
    await harness.pool.query(
      "insert into cluster_sealing_key (organization_id, cluster_key, public_key) values ($1, $2, $3)",
      [organizationId, clusterKey, sealingKey("A")],
    );
    await harness.pool.query(
      "insert into cluster_sealing_key_generator (organization_id, cluster_key, machine_id) values ($1, $2, $3)",
      [organizationId, clusterKey, machine("2")],
    );
  });

  it("forgets the awaited key and its backup, and the founder makes the new one in its place", async () => {
    reports = [{ result: "distributed", public_key: sealingKey("B"), machines: [] }];

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(started).toEqual(Result.succeed({ publicKey: sealingKey("B") }));
    expect(requests).toEqual([{ expected: null, generator: machine("1"), replaces: sealingKey("A") }]);
    expect(await stored()).toEqual({
      organization: [{ public_key: sealingKey("B"), recovery_blob: null }],
      cluster: [sealingKey("B")],
      generators: [],
    });
  });

  it("forgets every passkey's copy of the old key", async () => {
    await harness.pool.query(`insert into passkey (user_id, code, credential_id, algorithm, public_key, account)
      values ($1, 'aaaaaaaaaa', 'Y3JlZGVudGlhbA', 'es256', 'a2V5', 'member@example.com')`, [memberId]);
    await harness.pool.query(`insert into organization_recovery_copy (organization_id, user_id, holder_kind, holder_code, passkey_code, sealing_public_key, copy)
      values ($1, $2, 'passkey', 'aaaaaaaaaa', 'aaaaaaaaaa', $3, $4)`, [organizationId, memberId, sealingKey("A"), Buffer.alloc(80, 3).toString("base64")]);
    reports = [{ result: "distributed", public_key: sealingKey("B"), machines: [] }];

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(started).toEqual(Result.succeed({ publicKey: sealingKey("B") }));
    expect(await rows("organization_recovery_copy")).toEqual([]);
  });

  it("starts over on a retry after a Server made the new key but another still awaits the old one", async () => {
    sealings = [{ kind: "held", public_key: sealingKey("B") }, { kind: "awaits_recovery", public_key: sealingKey("A") }];
    reports = [{ result: "distributed", public_key: sealingKey("B"), machines: [] }];

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(started).toEqual(Result.succeed({ publicKey: sealingKey("B") }));
    expect(requests).toEqual([{ expected: null, generator: machine("1"), replaces: sealingKey("A") }]);
  });

  it.each([
    ["no key", "delete from cluster_sealing_key where organization_id = $1"],
    ["the new key", `update cluster_sealing_key set public_key = '${sealingKey("B")}' where organization_id = $1`],
  ])("finishes a Start fresh whose answer was lost, with %s recorded for the Cluster", async (_, recordCluster) => {
    await harness.pool.query(recordCluster, [organizationId]);
    sealings = [{ kind: "held", public_key: sealingKey("B") }];
    reports = [{ result: "distributed", public_key: sealingKey("B"), machines: [] }];

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(started).toEqual(Result.succeed({ publicKey: sealingKey("B") }));
    expect(requests).toEqual([{ expected: null, generator: machine("1"), replaces: sealingKey("A") }]);
    expect(await stored()).toMatchObject({
      organization: [{ public_key: sealingKey("B"), recovery_blob: null }],
      cluster: [sealingKey("B")],
    });
  });

  it.each<[string, BackfillSealingKeyReport]>([
    ["the Servers make no new key", { result: "no_candidate" }],
    ["the awaited key comes back first", { result: "distributed", public_key: sealingKey("A"), machines: [] }],
  ])("keeps the backup when %s", async (_, report) => {
    reports = [report];
    const before = await stored();

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(Result.isFailure(started)).toBe(true);
    expect((await stored()).organization).toEqual(before.organization);
  });

  it.each([
    ["the typed name differs", ownerId, "acme", "Validation"],
    ["the caller may not remove Servers", memberId, "Acme Inc", "Forbidden"],
  ])("forgets nothing when %s", async (_, userId, confirmation, refused) => {
    const before = await stored();

    const started = await run(provide(startFresh({ userId }, { organizationSlug: "acme", confirmation })));

    expect(Result.isFailure(started) && started.failure._tag).toBe(refused);
    expect(requests).toEqual([]);
    expect(await stored()).toEqual(before);
  });

  it.each<[string, Sealing[]]>([
    ["a Server holds the awaited key", [{ kind: "held", public_key: sealingKey("A") }, { kind: "awaits_recovery", public_key: sealingKey("A") }]],
    ["the Servers await different keys", [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "awaits_recovery", public_key: sealingKey("C") }]],
    ["no Server awaits a key", [{ kind: "held", public_key: sealingKey("A") }]],
  ])("forgets nothing when %s", async (_, reported) => {
    sealings = reported;
    const before = await stored();

    const started = await run(provide(startFresh({ userId: ownerId }, { organizationSlug: "acme", confirmation: "Acme Inc" })));

    expect(Result.isFailure(started) && started.failure).toMatchObject({ _tag: "Conflict", reason: "not_awaiting" });
    expect(requests).toEqual([]);
    expect(await stored()).toEqual(before);
  });

  it("shows the dialog the awaited key and every Sealed value to re-enter", async () => {
    const opened = await harness.runEffect(store.open);
    const api = { environment: randomUUID(), service: randomUUID() };
    const production = { project: "shop", environment: "production" };
    const commands: ConfigCommand[] = [
      { command: "create_project", id: randomUUID(), name: "shop", default_environment: api.environment },
      { command: "create_service", id: api.service, environment: production, name: "api", image: "whoami:1" },
      { command: "edit", environment: production, expect: null, changes: [
        { op: "set", path: "api.env.LOG_LEVEL", value: "debug" },
        { op: "set", path: "api.env.SECRET_KEY", value: sealedSecret(api, "SECRET_KEY") },
      ] },
    ];
    for (const command of commands) await opened.write(organizationId, command);

    const read = await run(provide(readStartFresh({ userId: ownerId }, "acme")));

    expect(read).toEqual(Result.succeed({
      name: "Acme Inc",
      awaits: sealingKey("A"),
      values: [{ project: "shop", environment: "production", service: "api", key: "SECRET_KEY" }],
    }));
  });
});
