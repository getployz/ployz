// @vitest-environment jsdom
import { createMemoryHistory, createRootRoute, createRouter } from "@tanstack/react-router";
import { expect, it } from "vitest";
import { Route } from "./new";

it.each([
  ["acme", "/new?template=n8n", "/cloud/acme/new?template=n8n"],
  ["acme", "/new?repo=acme/shop&utm_source=site", "/cloud/acme/new?repo=acme%2Fshop"],
  ["acme", "/new", "/cloud/acme/new"],
  [null, "/new?template=n8n", "/cloud"],
])("in organization %s, redirects %s to %s", async (activeOrganizationSlug, entry, destination) => {
  const root = createRootRoute({
    beforeLoad: () => ({
      session: {
        session: { id: "session", userId: "user", activeOrganizationSlug },
        user: { id: "user", name: "User", email: "user@example.test" },
      },
    }),
  });
  Object.assign(Route.options, { path: "/new", getParentRoute: () => root });
  const router = createRouter({
    routeTree: root.addChildren([Route]),
    history: createMemoryHistory({ initialEntries: [entry] }),
    isServer: false,
  });

  await router.load();

  expect(router.state.location.href).toBe(destination);
});
