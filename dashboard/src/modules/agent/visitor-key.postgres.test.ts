import { createHash } from "node:crypto";
import { it } from "@effect/vitest";
import type { MachineId } from "@ployz/sdk";
import { Effect, Layer } from "effect";
import { describe, expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { forgetVisitorKey, makeVisitorKey, visitorRead, VisitorSessionsLive } from "#/modules/agent/visitor-key.server";
import { organizationMachine } from "#/modules/machines/tables";
import { Ployz, type PloyzService, type PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const SHOP = "00000000-0000-4000-8000-00000000e101";
const SECRET = "ppair_fixture_store";
const CLUSTER_KEY = createHash("sha256").update(SECRET).digest("hex");

/** A Cloud capability for Server `fill`: its 32-byte identity, then Cloud's own seed. */
const capability = (fill: number) => `ployz1:${Buffer.concat([Buffer.alloc(32, fill), Buffer.alloc(32, 0xcc)]).toString("base64url")}`;

describe("visitor sessions", () => {
  // Catches a session kept past what it should dial: a forgotten or rotated key still reading the Servers, a Server
  // that joined never read, or a key the Servers dropped retried on a dead session forever.
  it.live("keeps one session per Organization until its key, its Servers or a read changes", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const dials: Array<ReadonlyArray<string>> = [];
      let closes = 0;
      let failing = false;
      const ployz = asTestDouble<PloyzService>()({
        connect: (options: Parameters<PloyzService["connect"]>[0]) => Effect.gen(function* () {
          dials.push(options.connections.flatMap((connection) => "management" in connection ? [connection.management] : []));
          yield* Effect.addFinalizer(() => Effect.sync(() => { closes += 1; }));
          return asTestDouble<PloyzSession>()({
            installedSpecs: () => failing ? Effect.fail(asTestDouble<never>()({})) : Effect.succeed({ specs: [], complete: true }),
          });
        }),
      });
      yield* Effect.gen(function* () {
        yield* seedStoreOrganization(SHOP);
        yield* enrollStoreServer(SHOP, { secret: SECRET, server: "1".repeat(32) as MachineId });
        const { drizzle } = yield* Database;
        const encryption = yield* SecretEncryption;
        yield* drizzle.update(organizationMachine).set({ encryptedCapability: encryption.encrypt(capability(1)) });
        const read = visitorRead(SHOP, (session) => session.installedSpecs("shop--production"));

        expect(yield* read).toEqual({ refused: "no_key" });
        const first = yield* makeVisitorKey(SHOP);
        expect(yield* read).toEqual({ answer: { specs: [], complete: true } });
        expect(yield* read).toMatchObject({ answer: {} });
        expect(dials).toHaveLength(1);
        // The dial keeps the Server's identity and swaps Cloud's seed for the visitor key's.
        expect(Buffer.from(dials[0]?.[0]?.slice("ployz1:".length) ?? "", "base64url").subarray(0, 32)).toEqual(Buffer.alloc(32, 1));
        expect(dials[0]?.[0]).not.toEqual(capability(1));

        yield* makeVisitorKey(SHOP);
        yield* read;
        expect(dials).toHaveLength(2);
        expect(dials[1]).not.toEqual(dials[0]);

        yield* drizzle.insert(organizationMachine).values({
          organizationId: SHOP, machineId: "2".repeat(32) as MachineId, clusterKey: CLUSTER_KEY, encryptedCapability: encryption.encrypt(capability(2)), isDialEntry: false,
        });
        yield* read;
        expect(dials).toHaveLength(3);
        expect(dials[2]).toHaveLength(2);

        failing = true;
        expect(yield* read).toEqual({ refused: "untrusted" });
        failing = false;
        yield* read;
        expect(dials).toHaveLength(4);

        yield* forgetVisitorKey(SHOP);
        expect(yield* read).toEqual({ refused: "no_key" });
        expect(closes).toBe(4);
        expect(first.publicKey).toMatch(/^[0-9a-f]{64}$/u);
      }).pipe(Effect.provide(Layer.merge(VisitorSessionsLive, Layer.succeed(Ployz, ployz))), Effect.provide(services));
    }).pipe(Effect.scoped), 30_000);
});
