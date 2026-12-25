// @vitest-environment jsdom

import type { ContainerObservation, Patch, ServiceId } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { Fleet, readNamespace } from "../live-cluster";
import { LiveClusterContext } from "../live-cluster-provider";
import { liveNamespaceQuery } from "../live-cluster.queries";
import { stagingQueryOptions } from "../staging.queries";
import { LiveEnvironment } from "./live-environment";

const NAMESPACE = "shop--prod";
const image = (digit: string) => `nginx@sha256:${digit.repeat(64)}`;
const serviceId = (name: string) => (name === "web" ? "a" : "b").repeat(32) as ServiceId;
const running = (name: string) => ({ ...containerFixture("1".repeat(32), serviceId(name).repeat(2)), namespace: NAMESPACE, resolved_spec: {
  service_id: serviceId(name), name, mode: { mode: "replicated", replicas: 1 }, container: { image: image("1"), pull_policy: "missing" },
} }) as ContainerObservation;
const staged = (...names: string[]) => ({
  namespace: NAMESPACE, sources: {}, revision: names.length, updatedAt: null, author: null, problem: null,
  patch: { namespace: NAMESPACE, services: Object.fromEntries(names.map((name) =>
    [serviceId(name), { edit: { name, edits: [{ image: { from: image("1"), to: image("2") } }] } }])) } as Patch,
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

/** The Environment with `web` staged and Details asked for, on a Fleet that finished connecting or didn't yet. */
async function openPage(settled: boolean) {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const machine = { call: async (command: string) => command === "list_containers" ? { containers: [running("web"), running("db")] } : {} } as Machine;
  const fleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, machine, problem: null }], null, settled);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const staging = stagingQueryOptions("ada", NAMESPACE).queryKey;
  client.setQueryData(liveNamespaceQuery(fleet, NAMESPACE).queryKey, { ...await readNamespace(fleet, NAMESPACE), fleet });
  client.setQueryData(staging, staged("web"));

  const root = createRootRoute();
  const signedIn = createRoute({ getParentRoute: () => root, id: "_protected" });
  const organization = createRoute({ getParentRoute: () => signedIn, path: "cloud/$organizationSlug" });
  const project = createRoute({ getParentRoute: () => organization, id: "_project" });
  const environment = createRoute({ getParentRoute: () => project, path: "$projectSlug/$environmentSlug" });
  const canvas = createRoute({ getParentRoute: () => environment, id: "_canvas", component: () => <LiveEnvironment namespace={NAMESPACE}>{null}</LiveEnvironment> });
  const index = createRoute({ getParentRoute: () => canvas, path: "/" });
  const router = createRouter({
    routeTree: root.addChildren([signedIn.addChildren([organization.addChildren([project.addChildren([environment.addChildren([canvas.addChildren([index])])])])])]),
    history: createMemoryHistory({ initialEntries: ["/cloud/ada/shop/prod?details=true"] }),
  });
  render(
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <RouterProvider router={router as never} />
      </LiveClusterContext.Provider>
    </QueryClientProvider>,
  );
  return { restage: (...names: string[]) => act(() => void client.setQueryData(staging, staged(...names))) };
}

it("leaves only the Deploy in Details within reach while Details is open, so an edit it doesn't show is never signed", async () => {
  const { restage } = await openPage(true);
  const details = await screen.findByRole("region", { name: "Resource inspector" });
  restage("web", "db");
  await screen.findByText("2 changes");

  const changes = within(details).getByRole("list", { name: "Changes" });
  expect(within(changes).queryByText("db")).toBeNull();
  const reachable = screen.getAllByRole("button", { name: "Deploy" }).filter((button) => button.closest("[inert]") === null);
  expect(reachable).toEqual([within(details).getByRole("button", { name: "Deploy" })]);
});

it("signs nothing while a Server is still being dialed, though Details is asked for", async () => {
  await openPage(false);
  const deploys = await screen.findAllByRole<HTMLButtonElement>("button", { name: /Deploy$/u });
  expect(deploys.map((button) => button.disabled)).toEqual([true]);
});
