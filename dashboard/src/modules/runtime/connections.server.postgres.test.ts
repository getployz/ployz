import { afterAll, beforeAll, expect, it } from "vitest";
import { sha256Hex } from "#/lib/hash.server";
import { witnessPairing } from "#/modules/runtime/connections.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";
import { makeSecretEncryption } from "#/utils/encrypted-secret.server";

const organizationId = "00000000-0000-4000-8000-000000000a71";
const secret = "connections-witness-pairing-secret";
const generation = sha256Hex(secret);
const encryption = makeSecretEncryption("test-encryption-secret");

let harness: PostgresTestHarness;
beforeAll(async () => {
  harness = await startPostgresTestHarness();
  await harness.pool.query("insert into organization (id, name, slug) values ($1,$2,$2)", [organizationId, "witness"]);
});
afterAll(() => harness.stop());

const witness = () => harness.runEffect(witnessPairing(organizationId));

it("witnesses the current pairing with only its own recorded Sealing Key, and none once removal starts", async () => {
  expect(await witness()).toBeNull();
  await harness.pool.query("insert into organization_pairing (organization_id, encrypted_pairing_secret, founder_claim_machine_id, founder_machine_id) values ($1,$2,$3,$3)",
    [organizationId, encryption.encrypt(secret), "1".repeat(32)]);
  await harness.pool.query("insert into cluster_sealing_key (organization_id, cluster_key, public_key) values ($1,$2,$3)",
    [organizationId, sha256Hex("an earlier pairing"), `${"B".repeat(43)}=`]);
  expect(await witness()).toEqual({ generation, sealingPublicKey: null });
  await harness.pool.query("insert into cluster_sealing_key (organization_id, cluster_key, public_key) values ($1,$2,$3)",
    [organizationId, generation, `${"A".repeat(43)}=`]);
  expect(await witness()).toEqual({ generation, sealingPublicKey: `${"A".repeat(43)}=` });
  await harness.pool.query("update organization_pairing set removal_started_at = now(), removal_endpoints = '[]' where organization_id = $1", [organizationId]);
  expect(await witness()).toBeNull();
  await harness.pool.query("delete from organization_pairing where organization_id = $1", [organizationId]);
  expect(await witness()).toBeNull();
});
