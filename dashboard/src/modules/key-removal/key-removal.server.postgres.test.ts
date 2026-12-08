import { createHash } from "node:crypto";
import { it } from "@effect/vitest";
import type { KeyRef, KeyTrustAnswer, MachineDetails, Signed } from "@ployz/sdk";
import { deviceCode } from "@ployz/sdk/authority";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { session, user } from "#/modules/identity/tables";
import { deliverKeyRemovals, keyRemovals, signKeyRemoval } from "#/modules/key-removal/key-removal.server";
import { memberKeyRemoval } from "#/modules/key-removal/tables";
import { organizationMachine } from "#/modules/machines/tables";
import { removeMembership } from "#/modules/organization/membership.server";
import { member } from "#/modules/organization/tables";
import { Ployz, type PloyzService, type PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { machineId } from "#/test/ids";
import { passkeyOf } from "#/test/passkey-approval";
import { enrollStoreServer, recordStoreSealingKey, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c647";
const SECRET = "ppair_fixture_store";
const CLUSTER = `${"A".repeat(43)}=`;
const UP = machineId("1");
const DOWN = machineId("2");
const DEVICE = "ab".repeat(32);
const STRANGER = "cd".repeat(32);

const removing = (key: KeyRef, cluster = CLUSTER): Signed => ({
  body: JSON.stringify({ cluster, change: { kind: "remove", key }, signer: { kind: "passkey" }, proposal: null }),
  signatures: [],
});

it.live("a removed member's passkeys and Devices stay pending until every Server took the removal an admin signed", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud();
    const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services)) as Effect.Effect<A, E, never>;
    const ownerId = yield* provided(seedStoreOrganization(ORGANIZATION));
    yield* provided(enrollStoreServer(ORGANIZATION, { secret: SECRET, server: UP }));
    yield* provided(recordStoreSealingKey(ORGANIZATION, CLUSTER, SECRET));
    const { drizzle } = yield* provided(Database);
    const encryption = yield* provided(SecretEncryption);
    yield* drizzle.insert(organizationMachine).values({
      organizationId: ORGANIZATION, machineId: DOWN, clusterKey: createHash("sha256").update(SECRET).digest("hex"),
      encryptedCapability: encryption.encrypt(`ployz1:cloud:${DOWN}`),
    });
    const memberOf = (email: string, name: string) => Effect.gen(function* () {
      const [person] = yield* drizzle.insert(user).values({ email, name }).returning();
      const id = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role: "member" });
      return id;
    });
    const linus = yield* memberOf("linus@example.test", "Linus");
    const mo = yield* memberOf("mo@example.test", "Mo");
    const linusKey = yield* provided(passkeyOf(linus));
    yield* drizzle.insert(session).values({
      id: crypto.randomUUID(), userId: linus, token: "linus-cli", expiresAt: new Date(Date.now() - 60_000), deviceCode: deviceCode(DEVICE),
    });

    const answers = new Map<string, KeyTrustAnswer>([
      [UP, { answer: "set", machine: UP, set: { outcome: "removed", code: deviceCode(DEVICE) } }],
      [DOWN, { answer: "refused", machine: DOWN, code: "unavailable", reason: "no route" }],
    ]);
    const sent: Array<{ machine: string; step: Signed }> = [];
    const details = asTestDouble<MachineDetails>()({ devices: [DEVICE], removed_keys: [] });
    const ployz = asTestDouble<PloyzService>()({
      connect: () => Effect.succeed(asTestDouble<PloyzSession>()({
        inspectMachine: (id: string) => id === UP ? Effect.succeed(details) : Effect.never,
        removeKey: (step: Signed, machine: string) => {
          sent.push({ machine, step });
          return Effect.succeed(answers.get(machine) ?? expect.fail(`no answer from ${machine}`));
        },
      })),
    });
    const withServers = <A, E, R>(effect: Effect.Effect<A, E, R>) => provided(effect.pipe(Effect.provideService(Ployz, ployz)));

    yield* provided(removeMembership(ORGANIZATION, mo, ownerId));
    yield* provided(removeMembership(ORGANIZATION, linus, ownerId));
    expect(yield* drizzle.select({ userId: memberKeyRemoval.userId }).from(memberKeyRemoval)).toEqual([{ userId: linus }]);
    yield* drizzle.delete(user).where(eq(user.id, linus));

    const pending = yield* withServers(keyRemovals(ORGANIZATION));
    expect(pending).toEqual({
      cluster: CLUSTER,
      removals: [{
        userId: linus, name: "Linus", email: "linus@example.test", signed: false,
        keys: [{ kind: "passkey", key: { algorithm: "es256", key: linusKey.key } }, { kind: "device", key: DEVICE }],
        waiting: [UP, DOWN], refused: [],
      }],
    });

    const refused = (steps: readonly Signed[]) => withServers(signKeyRemoval(ORGANIZATION, ownerId, { userId: linus, steps }).pipe(Effect.flip));
    expect(yield* refused([removing({ kind: "device", key: STRANGER })])).toMatchObject({ message: "That removal names other keys. Try again." });
    expect(yield* refused([removing({ kind: "device", key: DEVICE }, `${"B".repeat(43)}=`)])).toMatchObject({ message: "That removal names other keys. Try again." });
    expect(yield* refused([removing({ kind: "passkey", key: { algorithm: "es256", key: "someone-else" } })])).toMatchObject({ _tag: "KeyRemovalRefused" });
    expect(sent).toEqual([]);

    const steps = [removing({ kind: "passkey", key: { algorithm: "es256", key: linusKey.key } }), removing({ kind: "device", key: DEVICE })];
    yield* withServers(signKeyRemoval(ORGANIZATION, ownerId, { userId: linus, steps }));
    expect(sent.filter(({ machine }) => machine === UP).map(({ step }) => step)).toEqual(steps);
    expect(yield* withServers(keyRemovals(ORGANIZATION))).toMatchObject({ removals: [{ userId: linus, signed: true, waiting: [DOWN], refused: [] }] });

    answers.set(DOWN, { answer: "refused", machine: DOWN, code: "unauthenticated", reason: "unknown passkey" });
    yield* withServers(deliverKeyRemovals());
    expect(yield* withServers(keyRemovals(ORGANIZATION))).toMatchObject({
      removals: [{ userId: linus, signed: true, waiting: [DOWN], refused: [{ server: DOWN, reason: "unknown passkey" }] }],
    });

    answers.set(DOWN, { answer: "set", machine: DOWN, set: { outcome: "not_present", code: deviceCode(DEVICE) } });
    sent.length = 0;
    yield* withServers(deliverKeyRemovals());
    expect(sent.map(({ machine }) => machine)).toEqual([DOWN, DOWN]);
    expect(yield* drizzle.select().from(memberKeyRemoval).where(eq(memberKeyRemoval.organizationId, ORGANIZATION))).toEqual([]);
    expect(yield* withServers(keyRemovals(ORGANIZATION))).toEqual({ cluster: null, removals: [] });
  }), 40_000);
