// @vitest-environment jsdom
import { act } from "@testing-library/react";
import { renderToString } from "react-dom/server";
import { hydrateRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterContextProvider } from "@tanstack/react-router";
import { afterEach, expect, it, vi } from "vitest";
import { getDbClient } from "#/collections/scope";
import type { RuntimeMachineRecord, RuntimeSnapshot } from "#/modules/runtime/runtime.collection";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { machineRowOf, showRuntime } from "#/test/runtime-rows-seed";
import { useServerList } from "./use-servers";

const clients: QueryClient[] = [];

const machine: RuntimeMachineRecord = {
  id: "m1", name: "fra-1", subnet: null, joinedAt: null, publicIp: null, acceptsIngress: true, endpoints: [],
  acceptsBuilds: true, acceptsServices: true, storage: null, buildConcurrency: null, region: null, labels: {}, effectiveBuildConcurrency: 1,
  building: false, daemonVersion: "0.2.1", capabilities: [], sealing: null, degraded: null, hostPosture: null, membership: "up",
  heard: "answered", unanswered: false, observedContainerCount: 0, observedAt: "2026-07-01T00:00:00.000Z",
};

async function serverPage(queryClient: QueryClient, scope: { queryClient: QueryClient; sessionId: string; userId: string }) {
  const root = createRootRoute();
  const protectedRoute = createRoute({
    getParentRoute: () => root,
    id: "_protected",
    beforeLoad: () => ({ session: { session: { id: scope.sessionId }, user: { id: scope.userId } } }),
  });
  const index = createRoute({ getParentRoute: () => protectedRoute, path: "/" });
  const router = createRouter({
    routeTree: root.addChildren([protectedRoute.addChildren([index])]),
    history: createMemoryHistory({ initialEntries: ["/"] }),
  });
  await router.load();
  return (
    <QueryClientProvider client={queryClient}>
      <RouterContextProvider router={router}>
        <ServerList />
      </RouterContextProvider>
    </QueryClientProvider>
  );
}

function ServerList() {
  const { state, servers } = useServerList("acme");
  return <p>{state === "loading" ? "Server loading" : servers.map((server) => server.name).join(",")}</p>;
}

afterEach(async () => {
  document.body.innerHTML = "";
  for (const client of clients.splice(0)) {
    await getDbClient(client).cleanup();
    client.clear();
  }
});

it("hydrates the server's loading state when the runtime rows land before hydration", async () => {
  const queryClient = new QueryClient();
  clients.push(queryClient);
  const scope = { queryClient, sessionId: "session", userId: "user" };
  const page = await serverPage(queryClient, scope);
  const container = document.createElement("div");
  container.innerHTML = renderToString(page);
  document.body.append(container);
  expect(container.textContent).toBe("Server loading");

  showRuntime("acme", scope, { machines: [machine] });
  const errors = vi.fn();
  let root: ReturnType<typeof hydrateRoot> | undefined;
  try {
    await act(async () => {
      root = hydrateRoot(container, page, { onRecoverableError: errors });
    });
    expect(errors).not.toHaveBeenCalled();
    expect(container.textContent).toBe("fra-1");
  } finally {
    await act(async () => root?.unmount());
  }
});

it("renders and hydrates seeded servers directly on SSR with zero loading flash", async () => {
  const queryClient = new QueryClient();
  clients.push(queryClient);
  const scope = { queryClient, sessionId: "session", userId: "user" };
  const snapshot: RuntimeSnapshot = {
    status: { status: "live" },
    rows: [machineRowOf(machine)],
    at: "2026-07-01T00:00:00.000Z",
  };
  queryClient.setQueryData(runtimeSnapshotQueryOptions("acme").queryKey, snapshot);
  const page = await serverPage(queryClient, scope);
  const container = document.createElement("div");
  container.innerHTML = renderToString(page);
  document.body.append(container);
  expect(container.textContent).toBe("fra-1");

  const errors = vi.fn();
  let root: ReturnType<typeof hydrateRoot> | undefined;
  try {
    await act(async () => {
      root = hydrateRoot(container, page, { onRecoverableError: errors });
    });
    expect(errors).not.toHaveBeenCalled();
    expect(container.textContent).toBe("fra-1");
  } finally {
    await act(async () => root?.unmount());
  }
});
