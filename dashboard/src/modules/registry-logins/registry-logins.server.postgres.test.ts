import { it } from "@effect/vitest";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { pinPrivate } from "#/modules/live-cluster/live-cluster.server";
import { member } from "#/modules/organization/tables";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";
import { readRegistryLogins, removeRegistryLogin, requireLoginEditor } from "./registry-logins.server";

const ORGANIZATION = "00000000-0000-4000-8000-00000000d501";
const DIGEST = `sha256:${"a".repeat(64)}`;

const servers = () => {
  const removed: string[] = [];
  const session = asTestDouble<PloyzSession>()({
    registryLogins: () => Effect.succeed(["ghcr.io"]),
    removeRegistryLogin: (host: string) => Effect.sync(() => void removed.push(host)),
    resolveImage: (tag: string) => Effect.succeed(tag.startsWith("ghcr.io/") ? { digest: DIGEST } : "no_login" as const),
  });
  const runtime = withRows({
    cancel: () => Effect.void, attach: () => Effect.void,
    open: () => Effect.succeed({ status: "connected" as const, connected: session }),
  });
  return { removed, runtime };
};

it.live("a member sees which registries have a login, and only an admin adds or removes one", () => Effect.gen(function* () {
  const services = yield* storeTestCloud();
  const { removed, runtime } = servers();
  yield* Effect.gen(function* () {
    const ada = { userId: yield* seedStoreOrganization(ORGANIZATION) };
    const org = { organizationSlug: "shop" };
    const { drizzle } = yield* Database;
    yield* drizzle.update(member).set({ role: "member" }).where(eq(member.userId, ada.userId));
    expect(yield* readRegistryLogins(ada, org)).toEqual(["ghcr.io"]);
    const refused = { _tag: "Failure", failure: { _tag: "Forbidden" } };
    expect(yield* Effect.result(requireLoginEditor(ada, org))).toMatchObject(refused);
    expect(yield* Effect.result(removeRegistryLogin(ada, { ...org, host: "ghcr.io" }))).toMatchObject(refused);
    expect(removed).toEqual([]);

    yield* drizzle.update(member).set({ role: "admin" }).where(eq(member.userId, ada.userId));
    yield* requireLoginEditor(ada, org);
    yield* removeRegistryLogin(ada, { ...org, host: "ghcr.io" });
    expect(removed).toEqual(["ghcr.io"]);
  }).pipe(Effect.provideService(OrganizationRuntime, runtime), Effect.provide(services));
}), 30_000);

it.effect("a private tag takes the digest a Server read, and one without a login says to add it", () => Effect.gen(function* () {
  expect(yield* pinPrivate(ORGANIZATION, "ghcr.io/acme/web:1")).toEqual([{ tag: "ghcr.io/acme/web:1", image: `ghcr.io/acme/web:1@${DIGEST}` }]);
  expect(yield* Effect.result(pinPrivate(ORGANIZATION, "quay.io/acme/web:1"))).toMatchObject({
    _tag: "Failure", failure: { _tag: "Conflict", message: "quay.io/acme/web:1 needs a login. Add one in Organization settings." },
  });
}).pipe(Effect.provideService(OrganizationRuntime, asTestDouble<OrganizationRuntime["Service"]>()(servers().runtime))));
