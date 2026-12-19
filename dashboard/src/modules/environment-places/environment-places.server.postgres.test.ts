import { afterAll, beforeAll, expect, it } from "vitest";
import { organization } from "#/modules/organization/tables";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { findEnvironment, namespacesOf, placeOfEnvironment, placeOfNamespace } from "./environment-places.server";
import { environmentPlace } from "./tables";

const ACME = "00000000-0000-4000-8000-00000000e701";
const OTHER = "00000000-0000-4000-8000-00000000e702";

let harness: PostgresTestHarness;

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  await harness.db.insert(organization).values([{ id: ACME, name: "Acme", slug: "acme" }, { id: OTHER, name: "Other", slug: "other" }]);
  await harness.db.insert(environmentPlace).values([
    { organizationId: ACME, environmentId: "shop-prod", namespace: "shop-production", project: "shop", environment: "production" },
    { organizationId: ACME, environmentId: "shop-staging", namespace: "shop-staging", project: "shop", environment: "staging" },
    { organizationId: ACME, environmentId: "blog-prod", namespace: "blog-production", project: "blog", environment: "production" },
    { organizationId: OTHER, environmentId: "other-prod", namespace: "shop-production", project: "shop", environment: "production" },
  ]);
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

// Catches one Organization's crash mail, alerts or salts naming another's Environment that runs under the same Namespace.
it("finds an Environment only in its own Organization", async () => {
  expect(await harness.runEffect(placeOfNamespace(ACME, "shop-production")))
    .toEqual({ environmentId: "shop-prod", project: "shop", environment: "production" });
  expect(await harness.runEffect(placeOfNamespace(OTHER, "shop-production")))
    .toEqual({ environmentId: "other-prod", project: "shop", environment: "production" });
  expect(await harness.runEffect(placeOfEnvironment(OTHER, "shop-prod"))).toBeNull();
  expect(await harness.runEffect(namespacesOf(OTHER, ["shop-prod", "other-prod"]))).toEqual(new Map([["other-prod", "shop-production"]]));
});

it("names the one Environment the names fit, and refuses naming the choices when they fit several or none", async () => {
  expect(await harness.runEffect(findEnvironment(ACME, { project: "shop", environment: "staging" })))
    .toEqual({ ok: true, found: { environmentId: "shop-staging", project: "shop", environment: "staging" } });
  expect(await harness.runEffect(findEnvironment(ACME, { project: "blog" })))
    .toEqual({ ok: true, found: { environmentId: "blog-prod", project: "blog", environment: "production" } });
  expect(await harness.runEffect(findEnvironment(ACME, { environment: "production" }))).toEqual({
    ok: false,
    refusal: { code: "invalid_argument", message: "Name the Project and Environment: blog/production, shop/production.", details: null },
  });
  expect(await harness.runEffect(findEnvironment(ACME, { project: "docs" }))).toEqual({
    ok: false,
    refusal: { code: "not_found", message: "No Environment docs in this Organization.", details: null },
  });
});
