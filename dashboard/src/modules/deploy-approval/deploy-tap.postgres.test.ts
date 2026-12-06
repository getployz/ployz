import { createHash } from "node:crypto";
import { it } from "@effect/vitest";
import type { MachineDetails, RuntimeView } from "@ployz/sdk";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { gate, SIGNS_PICK } from "#/modules/deploy-approval/deploy-tap.server";
import { AuthLive } from "#/modules/identity/auth.server";
import { organizationMachine } from "#/modules/machines/tables";
import { OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { Ployz, type PloyzService, type PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { machineId } from "#/test/ids";
import { withRows } from "#/test/organization-runtime";
import { passkeyOf } from "#/test/passkey-approval";
import { enrollStoreServer, seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000d401";
const DOWN = machineId("1");
const UP = machineId("2");
const SECRET = "ppair_fixture_store";

it.live("a Deploy asks for the passkey while a Server is down, naming it, once the Servers that answer trust it", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloudWith(AuthLive);
    const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
    const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
    yield* provided(enrollStoreServer(ORGANIZATION, { secret: SECRET, server: UP }));
    yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const encryption = yield* SecretEncryption;
      yield* drizzle.insert(organizationMachine).values({
        organizationId: ORGANIZATION, machineId: DOWN, clusterKey: createHash("sha256").update(SECRET).digest("hex"),
        encryptedCapability: encryption.encrypt(`ployz1:cloud:${DOWN}`),
      });
    }));
    const passkey = yield* provided(passkeyOf(userId));
    const runtime = { device_enforcement: true, capabilities: SIGNS_PICK, sealing: { kind: "held", public_key: "cluster-key" } };
    const frame = asTestDouble<RuntimeView>()({
      services: [], containers: [], incomplete: [],
      machines: [{ machine: { id: DOWN, name: "machine-1", runtime } }, { machine: { id: UP, name: "machine-2", runtime } }],
    });
    const details = asTestDouble<MachineDetails>()({
      devices: [], grants: [], passkeys: [{ passkey: { public_key: { algorithm: "es256", key: passkey.key } } }],
    });
    // machine-1 is powered off: a read through the entry never answers.
    const ployz = asTestDouble<PloyzService>()({
      connect: () => Effect.succeed(asTestDouble<PloyzSession>()({ inspectMachine: (id: string) => id === UP ? Effect.succeed(details) : Effect.never })),
    });
    const session = asTestDouble<PloyzSession>()({
      runtimeRows: () => Effect.succeed(frame),
      observeNamespace: () => Effect.succeed({ containers: [], answered: [UP], unanswered: [{ machine: DOWN, name: "machine-1" }] }),
    });
    const tap = yield* provided(gate(userId, ORGANIZATION, [], { namespace: "shop-production", parents: Effect.succeed({}), needs: SIGNS_PICK }).pipe(
      Effect.provideService(Ployz, ployz),
      Effect.provideService(OrganizationRuntime, withRows(asTestDouble<OrganizationRuntimeService>()({
        open: () => Effect.succeed({ status: "connected" as const, connected: session }),
      }))),
    ));
    expect(tap).toMatchObject({ kind: "ready", cluster: "cluster-key", away: ["machine-1"], passkeys: [{ code: passkey.code }] });
  }), 40_000);
