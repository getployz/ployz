// @vitest-environment jsdom
import { useSyncExternalStore } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider } from "@tanstack/react-router";
import { afterEach, expect, it, vi } from "vitest";
import type { RowId } from "@ployz/sdk";
import { asTestDouble } from "#/lib/test-double";
import * as runtime from "#/providers/runtime-provider";
import * as uptime from "#/modules/uptime/uptime.queries";
import * as views from "#/modules/config-store/store-view.queries";
import * as freshness from "#/modules/config-store/store-freshness";
import * as removal from "../../_canvas/services/$serviceId/-components/useRemoveStoreService";
import * as trouble from "./use-container-trouble";
import { NodeContextMenu } from "./NodeContextMenu";
import { StoreServiceCard } from "./StoreServiceNode";
import { type DomainRow, type ServiceListing } from "#/modules/config-store/store-view-types";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

const store = { project: "shop", environment: "production" };
const service = asTestDouble<ServiceListing>()({ id: "web-id", row: "web-id:node" as RowId, name: "web", private_dns: "web", source: "image", change: null, applied: true, rollout: null, template: null });
const card = { service, changeCount: 0, runtimeIdentity: null, desiredReplicas: null, replicas: 1, trays: [], configTrays: [], notSet: [] };
const acme = asTestDouble<DomainRow>()({ kind: "custom", hostname: "acme.com", service: "web", status: "ready", port: null });

type DomainsRead = ReturnType<typeof views.useCachedStoreView>;

async function showCard(read: () => DomainsRead) {
  vi.spyOn(views, "useCachedStoreView").mockImplementation(read);
  vi.spyOn(freshness, "useSourceStates").mockReturnValue(new Map());
  vi.spyOn(freshness, "useImageStates").mockReturnValue(new Map());
  vi.spyOn(runtime, "useRuntimeService").mockReturnValue(asTestDouble<ReturnType<typeof runtime.useRuntimeService>>()({ runtime: null }));
  vi.spyOn(uptime, "useUnreachableHost").mockReturnValue(null);
  vi.spyOn(trouble, "useContainerTrouble").mockReturnValue(null);
  vi.spyOn(removal, "useRemoveStoreService").mockReturnValue(vi.fn());
  const root = createRootRoute({ component: Outlet });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", component: Outlet,
    beforeLoad: () => ({ session: { session: { id: "session-id" }, user: { id: "user-id" } } }) });
  const organization = createRoute({ getParentRoute: () => protectedRoute, path: "cloud/$organizationSlug", component: Outlet });
  const projectGroup = createRoute({ getParentRoute: () => organization, id: "_project", component: Outlet });
  const environment = createRoute({ getParentRoute: () => projectGroup, path: "$projectSlug/$environmentSlug",
    loader: () => ({ store, environmentId: "env-id" }), component: () => (
      <NodeContextMenu nodes={{ services: [card], unmountedVolumes: [], unmountedConfigs: [] }}>
        <StoreServiceCard {...card} selected={false} className="block" />
      </NodeContextMenu>
    ) });
  const router = createRouter({
    routeTree: root.addChildren([protectedRoute.addChildren([organization.addChildren([projectGroup.addChildren([environment])])])]),
    history: createMemoryHistory({ initialEntries: ["/cloud/acme/shop/production"] }),
  });
  render(<QueryClientProvider client={new QueryClient()}><RouterProvider router={router} /></QueryClientProvider>);
  return screen.findByRole("link", { name: /^web/ });
}

it("keeps a Service's open menu when its domains land", async () => {
  const listeners = new Set<() => void>();
  let read: DomainsRead = undefined;
  const card = await showCard(() => useSyncExternalStore((listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }, () => read));
  fireEvent.contextMenu(card);
  expect(await screen.findByRole("menuitem", { name: "View settings" })).toBeTruthy();

  act(() => {
    read = asTestDouble<DomainsRead>()({ ok: true, value: { domains: [acme] } });
    for (const listener of listeners) listener();
  });

  expect(await screen.findByText("acme.com")).toBeTruthy();
  expect(screen.getByRole("menuitem", { name: "View settings" })).toBeTruthy();
  // The open menu hides the rest of the page from the accessibility tree.
  expect(screen.getByRole("link", { name: /^web, acme\.com/, hidden: true })).toBe(card);
});

it("shows a Service whose domains fail without them", async () => {
  const card = await showCard(() => asTestDouble<DomainsRead>()({ ok: false, error: { _tag: "Unavailable" } }));
  expect(card.textContent).toContain("web");
});
