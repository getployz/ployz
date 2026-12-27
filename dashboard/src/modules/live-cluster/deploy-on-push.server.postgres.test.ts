import { it } from "@effect/vitest";
import type { Drive, DriveReport, MachineId, PushRule } from "@ployz/sdk";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { driveEnded, driveStarted } from "#/modules/driver/branch-ship.server";
import { type Actor, READ_GRANT } from "#/modules/identity/actor";
import { pushedServices, turnOffDeployOnPush } from "#/modules/live-cluster/deploy-on-push.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000d501";
const OUTSIDER = "00000000-0000-4000-8000-00000000d5ff";
const NAMESPACE = "shop--production";
const rule = asTestDouble<PushRule>()({ rule: "r1", namespace: NAMESPACE, repository: "acme/web", source: { repository_id: 42, branch: "main" }, services: ["web"] });
const install = (body: { readonly ended: boolean }) => JSON.stringify({ rule: { body: JSON.stringify({ namespace: NAMESPACE, ...body }), signatures: [] }, templates: {} });

it.live("relays only the end of a rule, for someone who may deploy there, and shows a reader how the last push went", () => Effect.gen(function* () {
  const services = yield* storeTestCloud();
  const relayed: Drive[] = [];
  const session = asTestDouble<PloyzSession>()({
    pushRules: () => Effect.succeed([rule]),
    drive: (drive: Drive) => Effect.sync(() => {
      relayed.push(drive);
      return asTestDouble<DriveReport>()({ rules: [{ rule: "r1", generation: 2, held: [], missed: [{ machine: "2".repeat(32) as MachineId, message: "it's off" }] }] });
    }),
  });
  const runtime = withRows({
    cancel: () => Effect.void, attach: () => Effect.void,
    open: () => Effect.succeed({ status: "connected" as const, connected: session }),
  });
  yield* Effect.gen(function* () {
    const ada = yield* seedStoreOrganization(ORGANIZATION);
    const readOnly: Actor = { userId: ada, credential: { kind: "token", id: "t", grant: READ_GRANT, made: "cli" } };
    const turnOff = (actor: Actor, body: { readonly ended: boolean }) => Effect.result(turnOffDeployOnPush(actor, { organizationSlug: "shop", install: install(body) }));
    const refusedAs = (tag: string) => ({ _tag: "Failure", failure: { _tag: tag } });

    expect(yield* turnOff({ userId: ada }, { ended: false })).toMatchObject(refusedAs("Validation"));
    expect(yield* turnOff({ userId: OUTSIDER }, { ended: true })).toMatchObject(refusedAs("NotFound"));
    expect(yield* turnOff(readOnly, { ended: true })).toMatchObject(refusedAs("Forbidden"));
    expect(relayed).toEqual([]);
    expect(yield* turnOff({ userId: ada }, { ended: true })).toMatchObject({ _tag: "Success", success: [{ message: "it's off" }] });
    expect(relayed).toEqual([{ kind: "rules", rules: [JSON.parse(install({ ended: true }))] }]);

    const drive = { organizationId: ORGANIZATION, repositoryId: 42, branch: "main", key: "push-1" };
    yield* driveStarted(drive, "b".repeat(40), [{ namespace: NAMESPACE, service: "web" }]);
    yield* driveEnded(drive, [{ namespace: NAMESPACE, service: "web", state: "failed", reason: "app.conf is missing" }]);
    expect(yield* pushedServices(readOnly, { organizationSlug: "shop", namespace: NAMESPACE }))
      .toMatchObject([{ service: "web", repository: "acme/web", branch: "main", last: { state: "failed", reason: "app.conf is missing" } }]);
    expect(yield* Effect.result(pushedServices({ userId: OUTSIDER }, { organizationSlug: "shop", namespace: NAMESPACE }))).toMatchObject(refusedAs("NotFound"));
  }).pipe(Effect.provideService(OrganizationRuntime, runtime), Effect.provide(services));
}), 30_000);
