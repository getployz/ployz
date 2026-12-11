import { readFileSync } from "node:fs";
import { isRedirect } from "@tanstack/react-router";
import { describe, expect, it } from "vitest";
import { requireOnboarding } from "./organization.route-data";

const ORGANIZATION = "/cloud/$organizationSlug";
const pages = [...new Set(
  [...readFileSync(new URL("../../routeTree.gen.ts", import.meta.url), "utf8").matchAll(/fullPath: '([^']+)'/gu)]
    .map(([, path]) => path ?? "")
    .filter((path) => path === ORGANIZATION || path.startsWith(`${ORGANIZATION}/`)),
)];
const visit = (path: string) => path.replace("$organizationSlug", "acme").replace(/\$\w+/gu, "x");
const where = (onboarding: boolean, pathname: string) => {
  try {
    requireOnboarding({ slug: "acme", onboarding }, pathname, { template: "n8n" });
    return null;
  } catch (thrown) {
    if (!isRedirect(thrown)) throw thrown;
    return { to: thrown.options.to, search: thrown.options.search };
  }
};
const opens = (path: string) => {
  const below = path.slice(ORGANIZATION.length + 1);
  const first = below.split("/")[0] ?? "";
  return first === "welcome" || first === "approve" || first.startsWith("$") || below === "~/settings";
};

describe("onboarding gate", () => {
  it("reads the Organization's pages", () => {
    expect(pages.length).toBeGreaterThan(20);
  });

  it.each(pages.filter((path) => !opens(path)))("sends a new member from %s to welcome, carrying what they came to deploy", (path) => {
    expect(where(true, visit(path))).toEqual({ to: "/cloud/$organizationSlug/welcome", search: { template: "n8n" } });
  });

  it.each(pages.filter(opens))("lets a new member open %s", (path) => {
    expect(where(true, visit(path))).toBeNull();
  });

  it.each(["welcome", "new", "approve"])("lets a new member open a Project named %s", (project) => {
    expect(where(true, `/cloud/acme/${project}/production`)).toBeNull();
  });

  it.each(pages)("lets everyone not onboarding open %s, but not welcome", (path) => {
    expect(where(false, visit(path))).toEqual(path.endsWith("/welcome") ? { to: "/cloud/$organizationSlug/~", search: undefined } : null);
  });
});
