import { expect, it } from "vitest";
import { clusterNameProblem, clusterNameView, defaultClusterName } from "#/modules/cluster-name/cluster-name";

it("defaults to the slug cut to one DNS label, never ending on a hyphen", () => {
  expect(defaultClusterName("acme")).toBe("acme");
  expect(defaultClusterName("a".repeat(70))).toBe("a".repeat(63));
  expect(defaultClusterName(`${"a".repeat(62)}-b`)).toBe("a".repeat(62));
});

it("accepts one DNS label and refuses anything else", () => {
  expect(clusterNameProblem("acme-2")).toBeNull();
  for (const bad of ["a".repeat(64), "Acme", "-acme", "acme-", "a_b", ""]) expect(clusterNameProblem(bad)).not.toBeNull();
});

it("shows a saved name applying while a Server is online, waiting while none is, and the default before founding", () => {
  const row = { id: "o", name: "acme", appliedName: null, refusal: null };
  expect(clusterNameView(undefined, "shop", "unfounded")).toMatchObject({ state: "current", name: "shop" });
  expect(clusterNameView(undefined, "shop", "online")).toMatchObject({ state: "unset", name: null });
  expect(clusterNameView(row, "shop", "unfounded")).toMatchObject({ state: "current", name: "acme" });
  expect(clusterNameView(row, "shop", "online")).toMatchObject({ state: "applying", name: "acme" });
  expect(clusterNameView(row, "shop", "offline")).toMatchObject({ state: "waiting", name: "acme" });
  expect(clusterNameView({ ...row, appliedName: "acme" }, "shop", "offline")).toMatchObject({ state: "current" });
  expect(clusterNameView({ ...row, refusal: "Needs a newer Ployz on your servers." }, "shop", "online")).toMatchObject({ state: "refused", refusal: "Needs a newer Ployz on your servers." });
});
