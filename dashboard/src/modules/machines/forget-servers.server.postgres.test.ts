import { it } from "@effect/vitest";
import type { Client, MachineId } from "@ployz/sdk";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { forgetServers } from "#/modules/machines/forget-servers.server";
import { makePloyzLayer } from "#/modules/runtime/ployz.server";
import { organizationPairing } from "#/modules/runtime/tables";
import { Database } from "#/server/database.server";
import { seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

const ORGANIZATION = "00000000-0000-4000-8000-00000000f001";
const FOUNDER = "0".repeat(32);

/** Cloud whose every connection attempt to a Server connects (`answers`) or fails. One that answers is machine-1. */
const cloud = (answers: boolean) => Effect.gen(function* () {
  const ployz = makePloyzLayer({
    connect: async () => {
      if (!answers) throw new Error("no route to the Server");
      return asTestDouble<Client>()({ close: async () => undefined, inspect: async () => ({ machine: { name: "machine-1" } }) });
    },
  });
  return yield* storeTestCloudWith(ployz);
});

/** A signed-up owner's Organization whose founder completed, a Project with a queued Deploy, and enrollment rows. */
it.live("forgetting clears a pairing whose removal is stuck waiting on Servers that are gone", () => Effect.gen(function* () {
  const services = yield* cloud(false);
  yield* Effect.gen(function* () {
    const userId = yield* seedStoreOrganization(ORGANIZATION);
    const { drizzle } = yield* Database;
    const encryption = yield* SecretEncryption;
    const joiner = "2".repeat(32);
    yield* drizzle.insert(organizationPairing).values({
      organizationId: ORGANIZATION, encryptedPairingSecret: encryption.encrypt("ppair_stuck"), founderPublicKey: "founder-key",
      founderClaimMachineId: FOUNDER as MachineId, founderMachineId: FOUNDER as MachineId, removalStartedAt: new Date(),
      removalEndpoints: [
        { status: "pending", machineId: FOUNDER as MachineId, encryptedExpected: encryption.encrypt("ployz1:cloud") },
        { status: "unknown", machineId: joiner as MachineId },
      ],
    });
    const forgotten = yield* forgetServers({ userId, organizationId: ORGANIZATION });
    expect(forgotten).toMatchObject({
      ok: true,
      value: { servers: [{ id: FOUNDER, reach: "didnt_answer" }, { id: joiner, reach: "no_connection" }] },
    });
    expect(yield* drizzle.select().from(organizationPairing)).toEqual([]);
  }).pipe(Effect.provide(services));
}), 60_000);
