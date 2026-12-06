import { testConfigEnvironment } from "#/test/config-environment";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { ConfigProvider, Effect, Layer, Result } from "effect";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { OrganizationRuntime, type RuntimeEntry } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { recoverWithPasskey, wrapPasskeyCopy } from "#/modules/sealing/passkey-copy.server";
import type { RecoverSealingKeyWithPasskeyRequest, WrapSealingKeyForPasskeyRequest } from "#/modules/sealing/passkey-recovery-sdk";
import { AppConfig } from "#/server/config.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { withRows } from "#/test/organization-runtime";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const organizationId = "00000000-0000-4000-8000-000000000f61";
const ownerId = "00000000-0000-4000-8000-000000000f62";
const encryption = makeSecretEncryption("passkey-copy-test-encryption-secret");
const machine = (digit: string) => digit.repeat(32) as MachineId;
const sealingKey = (letter: string) => `${letter.repeat(43)}=`;
const blob = (fill: number) => Buffer.alloc(80, fill).toString("base64");
const credentialId = "Y3JlZGVudGlhbA";
const assertion = { credential_id: credentialId, authenticator_data: "AQID", client_data_json: "AQID", signature: "AQID" };
const declaration = (key: string) => JSON.stringify({ passkey: credentialId, sealing_key: key });

type Sealing = { kind: "held"; public_key: string } | { kind: "awaits_recovery"; public_key: string };

describe("passkey copies", () => {
  let harness: PostgresTestHarness;
  let sealings: Sealing[];
  const opened: (MachineId | undefined)[] = [];
  const wraps: [MachineId, WrapSealingKeyForPasskeyRequest][] = [];
  const recovers: [MachineId, RecoverSealingKeyWithPasskeyRequest][] = [];

  const run = <A, E>(operation: Effect.Effect<A, E, never>) => harness.runEffect(Effect.result(operation));
  const provide = <A, E, R>(operation: Effect.Effect<A, E, R>) => {
    const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
      env: { ...testConfigEnvironment(), DATABASE_URL: harness.databaseUrl },
    }))));
    const session = asTestDouble<PloyzSession>()({
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        machines: sealings.map((sealing, index) => ({
          machine: { id: machine(String(index + 1)), public_key: Array.from({ length: 32 }, () => index + 1), runtime: { sealing } },
        })),
      })),
      wrapSealingKeyForPasskey: (target: MachineId, request: WrapSealingKeyForPasskeyRequest) => Effect.sync(() => {
        wraps.push([target, request]);
        return { copy: blob(4) };
      }),
      recoverSealingKeyWithPasskey: (target: MachineId, request: RecoverSealingKeyWithPasskeyRequest) => Effect.sync(() => {
        recovers.push([target, request]);
        return { public_key: sealingKey("A") };
      }),
    });
    return operation.pipe(
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(OrganizationRuntime, withRows({
        cancel: () => Effect.void, attach: () => Effect.void,
        open: (_: string, entry?: RuntimeEntry) => Effect.sync(() => {
          opened.push(entry !== undefined && "only" in entry ? entry.only : undefined);
          return { status: "connected" as const, connected: session };
        }),
      })),
      Effect.provide(config),
    ) as Effect.Effect<A, E, never>;
  };
  const copies = async () => (await harness.pool.query(
    "select passkey_code, sealing_public_key, copy from organization_passkey_copy order by sealing_public_key",
  )).rows;

  beforeAll(async () => {
    harness = await startPostgresTestHarness();
  }, 60_000);

  afterAll(async () => {
    await harness?.stop();
  });

  beforeEach(async () => {
    sealings = [{ kind: "held", public_key: sealingKey("A") }];
    opened.length = 0;
    wraps.length = 0;
    recovers.length = 0;
    await harness.pool.query(`
      truncate table organization, "user" cascade;
      insert into organization (id, name, slug) values ('${organizationId}', 'Acme Inc', 'acme');
      insert into "user" (id, email, name) values ('${ownerId}', 'owner@example.com', 'Owner');
      insert into member (id, organization_id, user_id, role, created_at)
      values (gen_random_uuid(), '${organizationId}', '${ownerId}', 'owner', now());
      insert into passkey (user_id, code, credential_id, algorithm, public_key, account)
      values ('${ownerId}', 'aaaaaaaaaa', '${credentialId}', 'es256', 'a2V5', 'owner@example.com');
    `);
    await harness.pool.query(
      `insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id)
       values ($1, $2, $3, $3)`,
      [organizationId, JSON.stringify(encryption.encrypt("passkey-copy-test-pairing-secret")), machine("1")],
    );
  });

  it("keeps the copy a Server holding the key wraps for your passkey, until the passkey goes", async () => {
    sealings = [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "held", public_key: sealingKey("A") }];
    const body = declaration(sealingKey("A"));

    const wrapped = await run(provide(wrapPasskeyCopy({ userId: ownerId }, { organizationSlug: "acme", body, assertion })));

    expect(Result.isSuccess(wrapped)).toBe(true);
    expect(wraps).toEqual([[machine("2"), { declaration: { body, signatures: [], assertions: [assertion] } }]]);
    expect(await copies()).toEqual([{ passkey_code: "aaaaaaaaaa", sealing_public_key: sealingKey("A"), copy: blob(4) }]);

    await harness.pool.query("delete from passkey where user_id = $1", [ownerId]);
    expect(await copies()).toEqual([]);
  });

  it("asks no Server to wrap a key they don't hold", async () => {
    const wrapped = await run(provide(wrapPasskeyCopy({ userId: ownerId }, {
      organizationSlug: "acme", body: declaration(sealingKey("B")), assertion,
    })));

    expect(Result.isFailure(wrapped) && wrapped.failure).toMatchObject({ _tag: "Conflict" });
    expect(wraps).toEqual([]);
    expect(await copies()).toEqual([]);
  });

  it("hands the key only to the founder awaiting it", async () => {
    sealings = [{ kind: "awaits_recovery", public_key: sealingKey("A") }, { kind: "awaits_recovery", public_key: sealingKey("A") }];
    const input = { organizationSlug: "acme", body: "{}", assertion, sealed: blob(5) };

    const recovered = await run(provide(recoverWithPasskey({ userId: ownerId }, input)));

    expect(recovered).toEqual(Result.succeed({ publicKey: sealingKey("A") }));
    expect(opened.at(-1)).toBe(machine("1"));
    expect(recovers).toEqual([[machine("1"), { statement: { body: "{}", signatures: [], assertions: [assertion] }, sealed: blob(5) }]]);
  });

  it.each<[string, Sealing[]]>([
    ["no Server awaits a key", [{ kind: "held", public_key: sealingKey("A") }]],
    ["only a Server other than the founder awaits it", [{ kind: "held", public_key: sealingKey("B") }, { kind: "awaits_recovery", public_key: sealingKey("A") }]],
  ])("refuses to recover when %s", async (_, reported) => {
    sealings = reported;

    const recovered = await run(provide(recoverWithPasskey({ userId: ownerId }, {
      organizationSlug: "acme", body: "{}", assertion, sealed: blob(5),
    })));

    expect(Result.isFailure(recovered) && recovered.failure).toMatchObject({ _tag: "Conflict", reason: "not_awaiting" });
    expect(recovers).toEqual([]);
  });
});
