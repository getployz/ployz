import { expect, test } from "vitest";
import { environmentOf, findEnvironment } from "./places";

const known = ["shop--production", "shop--staging", "blog-production", "shop-legacy", "ployz-system"];

test("an Environment is read from its Namespace, and a Namespace that spells none is no Environment", () => {
  expect(environmentOf("shop--production")).toEqual({ project: "shop", environment: "production" });
  expect(environmentOf("my-app-production")).toEqual({ project: "my-app", environment: "production" });
  for (const none of ["shop-legacy", "ployz-system", "ab--prod", "shop/web", ""]) expect(environmentOf(none), none).toBeNull();
});

test("a command finds the one Environment its names leave, and refuses when none or several fit", () => {
  expect(findEnvironment([], { project: "shop", environment: "qa" })).toEqual({ ok: true, found: { namespace: "shop--qa", project: "shop", environment: "qa" } });
  expect(findEnvironment(known, { project: "blog", environment: "production" })).toEqual({ ok: true, found: { namespace: "blog-production", project: "blog", environment: "production" } });
  expect(findEnvironment(known, { environment: "staging" })).toEqual({ ok: true, found: { namespace: "shop--staging", project: "shop", environment: "staging" } });
  expect(findEnvironment(known, { project: "shop" })).toMatchObject({ ok: false, refusal: { code: "invalid_argument", message: "Name the Project and Environment: shop/production, shop/staging." } });
  expect(findEnvironment(known, { project: "docs" })).toMatchObject({ ok: false, refusal: { code: "not_found", message: "No Environment docs in this Organization." } });
  expect(findEnvironment(["shop-legacy"], {})).toMatchObject({ ok: false, refusal: { code: "not_found" } });
  expect(findEnvironment(known, { project: "ab", environment: "production" })).toMatchObject({ ok: false, refusal: { code: "invalid_argument" } });
});
