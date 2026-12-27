import { it } from "@effect/vitest";
import type { MachineDetails, Patch } from "@ployz/sdk";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { editStaging, handOffStaging } from "#/modules/drafts/drafts.server";
import { organizationMachine, organizationSealingKey } from "#/modules/machines/tables";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { Ployz, type PloyzService, type PloyzSession } from "#/modules/runtime/ployz.server";
import { machineFixture, machineRowFixture, runtimeViewFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { Database } from "#/server/database.server";
import { machineId } from "#/test/ids";
import { enrollStoreServer, seedStoreOrganization, sendsNowhere, storeTestCloud } from "#/test/store-cloud";
import { browserTerms, dropRanStaging, handOffDeploy } from "./live-cluster.server";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c750";
const SECRET = "ppair_fixture_terms";
const UP = machineId("1");
const OFFLINE = machineId("2");
const UNKNOWN = machineId("3");

it.live("asks a passkey for a browser without waiting for an offline Server, and names those that answered first", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud();
    const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services)) as Effect.Effect<A, E, never>;
    const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
    yield* provided(enrollStoreServer(ORGANIZATION, { secret: SECRET, server: OFFLINE }));
    const { drizzle } = yield* provided(Database);
    yield* drizzle.update(organizationMachine).set({ managementIdentity: "b".repeat(64) });
    const [enrolled] = yield* drizzle.select().from(organizationMachine);
    if (enrolled === undefined) return expect.fail("the offline Server wasn't enrolled");
    yield* drizzle.insert(organizationMachine).values([
      { ...enrolled, isDialEntry: false, machineId: UP, managementIdentity: "a".repeat(64) },
      { ...enrolled, isDialEntry: false, machineId: UNKNOWN, managementIdentity: "c".repeat(64) },
    ]);
    yield* drizzle.insert(organizationSealingKey).values({ organizationId: ORGANIZATION, publicKey: `${"A".repeat(43)}=` });
    const view = runtimeViewFixture({ machines: [
      machineRowFixture({ machine: machineFixture(UP, "web-1") }),
      machineRowFixture({ machine: machineFixture(OFFLINE, "web-2"), membership: "unknown", heard: "unanswered" }),
      machineRowFixture({ machine: machineFixture(UNKNOWN, "web-3"), membership: "unknown" }),
    ] });
    const ployz = asTestDouble<PloyzService>()({
      connect: () => Effect.succeed(asTestDouble<PloyzSession>()({
        inspectMachine: (id: string) => id === OFFLINE ? Effect.never
          : Effect.succeed(asTestDouble<MachineDetails>()({ id: machineId(id === UP ? "1" : "3"), public_key: [1], devices: [], passkeys: [], grants: [] })),
      })),
    });
    const terms = yield* provided(browserTerms({ userId }, { organizationSlug: "shop" }).pipe(
      Effect.provideService(Ployz, ployz),
      Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({ rows: () => Effect.succeed({ kind: "rows" as const, view }) })),
      Effect.timeout("8 seconds"),
    ));
    expect(terms).toMatchObject({ kind: "ready", members: [{ id: UP }, { id: UNKNOWN }], servers: [{ id: UP }, { id: UNKNOWN }, { id: OFFLINE }] });
  }), 30_000);

it.live("hands the rules a person signed on to the Servers, and the first build they asked for", () =>
  Effect.gen(function* () {
    const inngest = sendsNowhere();
    const services = yield* storeTestCloud({ inngest });
    const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services)) as Effect.Effect<A, E, never>;
    const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
    const rule = { rule: { body: "{}", signatures: [] }, templates: {} };
    yield* provided(handOffDeploy({ userId }, {
      organizationSlug: "shop", key: "k".repeat(32), namespace: "shop--prod", plan: JSON.stringify({ specs: [{ name: "db" }], versions: [], rules: [rule] }),
      removals: [], firstCopies: {}, shipped: JSON.stringify({ namespace: "shop--prod" }), builds: [{ repositoryId: 42, branch: "main", services: ["web"] }],
    }));
    expect(inngest.send).toHaveBeenCalledWith(expect.objectContaining({ data: expect.objectContaining({ ask: expect.objectContaining({
      kind: "signed_rules", rules: [rule], builds: [{ repositoryId: 42, branch: "main", services: [{ namespace: "shop--prod", service: "web" }] }], plan: expect.objectContaining({ specs: [{ name: "db" }] }),
    }) }) }));
  }), 30_000);

it.live("keeps a value staged that runs only until a Deploy on its way lands", () =>
  Effect.gen(function* () {
    const services = yield* storeTestCloud();
    const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services)) as Effect.Effect<A, E, never>;
    const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
    const web = "1".repeat(32);
    const grace = (to: number) => ({ stop_timeout: { from: 30, to } });
    const patch = (to: number): Patch => ({ namespace: "shop", services: { [web]: { edit: { name: "web", edits: [grace(to)] } } } });
    yield* provided(editStaging(ORGANIZATION, "shop", [{ stage: { service_id: web, name: "web", edit: grace(41) } }], { kind: "person", userId }));
    // 41 runs, 62 is on its way, and 41 waits behind it.
    for (const to of [62, 41]) yield* provided(handOffStaging(ORGANIZATION, "shop", JSON.stringify(patch(to)), "lane"));
    const left = yield* provided(dropRanStaging({ userId }, { organizationSlug: "shop", namespace: "shop" }).pipe(
      Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntimeService>()({
        open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ alreadyRuns: (asked: Patch) => Effect.succeed(asked) }) }),
      })),
    ));
    expect(left.patch).toEqual(patch(41));
  }), 30_000);
