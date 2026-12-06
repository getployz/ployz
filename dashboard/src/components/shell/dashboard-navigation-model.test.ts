import type { RegisteredRouter } from "@tanstack/react-router";
import { describe, expect, it } from "vitest";

import {
  createDashboardNavigation,
  getDashboardDestination,
  getDashboardSectionFromStaticData,
  type DashboardSection,
} from "#/components/shell/dashboard-navigation-model";

type RegisteredRouteId = RegisteredRouter["routeTree"]["types"]["fileRouteTypes"]["id"];

const environment = {
  kind: "environment",
  organizationSlug: "acme",
  projectSlug: "storefront",
  environmentSlug: "production",
} as const;
const organization = { kind: "all", organizationSlug: "acme" } as const;

describe("dashboard navigation model", () => {
  it("marks the current place of an Environment and links it to that Environment", () => {
    const { places } = createDashboardNavigation(environment, { section: "logs" });

    const current = places.filter((place) => place.current);
    expect(current.map((place) => place.label)).toEqual(["Logs"]);
    expect(current[0]).toMatchObject({
      params: { organizationSlug: "acme", projectSlug: "storefront", environmentSlug: "production" },
      search: {},
    });
  });

  it("marks the organization's current place, and an Environment links back to the organization and its settings", () => {
    const { places, organization: none } = createDashboardNavigation(organization, { section: "servers" });
    expect(places.filter((place) => place.current).map((place) => place.label)).toEqual(["Servers"]);
    expect(none).toEqual([]);

    const back = createDashboardNavigation(environment, { section: "logs" }).organization;
    expect(back.map((place) => place.label)).toEqual(["Projects", "Servers", "Activity", "Organization"]);
    expect(back.length).toBeGreaterThan(0);
    expect(back.every((place) => !place.current && place.params.organizationSlug === "acme")).toBe(true);
  });

  it("gives Settings no sections: it is one page", () => {
    const settings = createDashboardNavigation(environment, { section: "settings" }).places.find((place) => place.current);
    expect(settings?.label).toBe("Settings");
    expect(settings?.sections).toEqual([]);
    expect(createDashboardNavigation(environment, { section: "logs" }).places
      .filter((place) => place.sections.length).map((place) => place.label)).toEqual(["Deployments"]);
  });

  it("lists Deployments' Runs and Versions, open by the route", () => {
    const environmentRoute = "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug";
    const open = (routeId: RegisteredRouteId, section: DashboardSection = "deployments") =>
      createDashboardNavigation(environment, { section, routeId }).places
        .find((place) => place.label === "Deployments");

    const runs = open(`${environmentRoute}/deployments/`);
    expect(runs?.current).toBe(true);
    expect(runs?.sections.find((item) => item.current)?.label).toBe("Runs");
    expect(open(`${environmentRoute}/deployments/$deploymentId`)?.sections.find((item) => item.current)?.label).toBe("Runs");
    expect(open(`${environmentRoute}/deployments/versions`)?.sections.find((item) => item.current)?.label).toBe("Versions");
    expect(open(`${environmentRoute}/logs`, "logs")?.sections.some((item) => item.current)).toBe(false);
  });

  it("lists Servers' pages, open by the route, the switch under Public networking", () => {
    const serversRoute = "/_protected/cloud/$organizationSlug/_org/~/servers";
    const open = (routeId: RegisteredRouteId) =>
      createDashboardNavigation(organization, { section: "servers", routeId }).places.find((place) => place.label === "Servers");
    const current = (routeId: RegisteredRouteId) => open(routeId)?.sections.filter((item) => item.current).map((item) => item.label);

    expect(open(`${serversRoute}/`)?.sections.map((item) => item.label)).toEqual(["Servers", "Public networking", "Private networking", "Builds"]);
    expect(current(`${serversRoute}/`)).toEqual(["Servers"]);
    expect(current(`${serversRoute}/$serverId`)).toEqual(["Servers"]);
    expect(current(`${serversRoute}/public-networking/`)).toEqual(["Public networking"]);
    expect(current(`${serversRoute}/public-networking/switch`)).toEqual(["Public networking"]);
    expect(current(`${serversRoute}/private-networking`)).toEqual(["Private networking"]);
    expect(current(`${serversRoute}/builds`)).toEqual(["Builds"]);
  });

  it("makes Billing a section of Organization, only when billing is configured", () => {
    const settings = (section: "organization-settings" | "billing", search: { section?: "general" | "members" | "tokens" | "github" }, billingEnabled: boolean) =>
      createDashboardNavigation(organization, { section, search, billingEnabled }).places.find((place) => place.label === "Organization");

    const billing = settings("billing", {}, true);
    expect(billing?.current).toBe(true);
    expect(billing?.sections.filter((item) => item.current).map((item) => item.label)).toEqual(["Billing"]);
    const integrations = createDashboardNavigation(organization, { section: "integrations" }).places.find((place) => place.label === "Organization");
    expect(integrations?.current).toBe(true);
    expect(integrations?.sections.find((item) => item.current)?.label).toBe("Integrations");
    expect(settings("organization-settings", { section: "github" }, true)?.sections.find((item) => item.current)?.label).toBe("GitHub");
    expect(settings("organization-settings", { section: "tokens" }, true)?.sections.find((item) => item.current)?.label).toBe("Tokens");
    expect(settings("organization-settings", {}, false)?.sections.map((item) => item.label)).not.toContain("Billing");
  });

  it("keeps a section across scopes where it exists, else falls back to the scope's home", () => {
    expect(getDashboardDestination(organization, "logs")).toEqual({
      to: "/cloud/$organizationSlug/~",
      params: { organizationSlug: "acme" },
      search: {},
    });
    expect(getDashboardDestination({ kind: "all", organizationSlug: "other" }, "servers")).toEqual({
      to: "/cloud/$organizationSlug/~/servers",
      params: { organizationSlug: "other" },
      search: {},
    });
    expect(getDashboardDestination(environment, "billing").to).toBe(
      "/cloud/$organizationSlug/$projectSlug/$environmentSlug",
    );
    expect(getDashboardDestination({ ...environment, environmentSlug: "staging" }, "settings")).toEqual({
      to: "/cloud/$organizationSlug/$projectSlug/$environmentSlug/settings",
      params: { organizationSlug: "acme", projectSlug: "storefront", environmentSlug: "staging" },
      search: {},
    });
  });

  it("reads the current place from the route's static data, and a page without one is Architecture", () => {
    expect(getDashboardSectionFromStaticData({ section: "logs" })).toBe("logs");
    expect(getDashboardSectionFromStaticData({})).toBe("architecture");
    expect(getDashboardSectionFromStaticData(undefined)).toBe("architecture");
  });
});
