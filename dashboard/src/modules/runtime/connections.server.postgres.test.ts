import { afterAll, beforeAll, expect, it } from "vitest";
import { sha256Hex } from "#/lib/hash.server";
import { knownAddresses, recordMachineAddresses, witnessPairing } from "#/modules/runtime/connections.server";
import { machineFixture, machineRowFixture } from "#/modules/runtime/runtime-rows.test-fixture";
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

it("dials the addresses Cloud stored until this process folds the Cluster's rows", async () => {
  const stored = "00000000-0000-4000-8000-000000000a72";
  const [joiner, ingress] = ["2".repeat(32), "3".repeat(32)];
  await harness.pool.query("insert into organization (id, name, slug) values ($1,$2,$2)", [stored, "stored-addresses"]);
  await harness.pool.query("insert into enrollment_allocation (organization_id, cluster_key, assignments) values ($1,$2,$3)", [stored, generation,
    JSON.stringify([{ machine: { id: joiner, public_ip: "203.0.113.2", advertised_endpoints: ["[2001:db8::2]:51820", "203.0.113.2:51820"] } }])]);
  await harness.pool.query(`insert into organization_cluster_domain (organization_id, endpoint, name, encrypted_token, reserved_at, lease_renewed_at, traffic)
    values ($1, 'https://dns.test', 'stored', $2, now(), now(), $3)`, [stored, encryption.encrypt("token"),
    JSON.stringify({ kind: "probed", reachable: [{ machineId: ingress, address: "198.51.100.3" }], unreachable: [{ machineId: joiner, address: "203.0.113.9" }] })]);
  const known = () => harness.runEffect(knownAddresses(stored, generation));
  const fromStore = {
    [joiner]: ["203.0.113.2", "2001:db8::2", "203.0.113.9"],
    [ingress]: ["198.51.100.3"],
  };
  expect(Object.fromEntries(await known())).toEqual(fromStore);
  const folded = { machines: [machineRowFixture({ machine: machineFixture(ingress, "ingress", { public_ip: "198.51.100.4", advertised_endpoints: [] }) })] };
  recordMachineAddresses(stored, "an earlier pairing", folded);
  expect(Object.fromEntries(await known())).toEqual(fromStore);
  recordMachineAddresses(stored, generation, folded);
  expect(Object.fromEntries(await known())).toEqual({ [ingress]: ["198.51.100.4"] });
});
