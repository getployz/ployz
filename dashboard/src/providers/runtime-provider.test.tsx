// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterContextProvider } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { getDbClient } from "#/collections/scope";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RuntimeMachineRecord, RuntimeSnapshot } from "#/modules/runtime/runtime.collection";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { containerRow, containerRowOf, machineRowOf } from "#/test/runtime-rows-seed";
import {
  RuntimeProvider,
  useClusterReleased,
  useRuntimeService,
  useRuntimeStatus,
} from "./runtime-provider";

type RuntimeEventListener = (event: MessageEvent) => void;

const eventSources: FakeEventSource[] = [];
const clients: QueryClient[] = [];

class FakeEventSource {
  private readonly listeners = new Map<string, RuntimeEventListener>();

  constructor(_url: string) {
    eventSources.push(this);
  }

  addEventListener(type: string, listener: RuntimeEventListener) {
    this.listeners.set(type, listener);
  }

  removeEventListener(type: string, listener: RuntimeEventListener) {
    if (this.listeners.get(type) === listener) this.listeners.delete(type);
  }

  close() {}

  emit(type: string, data: string) {
    this.listeners.get(type)?.(new MessageEvent(type, { data }));
  }
}

vi.stubGlobal("EventSource", FakeEventSource);

afterEach(async () => {
  cleanup();
  for (const client of clients.splice(0)) { await getDbClient(client).cleanup(); client.clear(); }
  eventSources.length = 0;
});

function latestEventSource() {
  const eventSource = eventSources.at(-1);
  if (!eventSource) throw new Error("Expected RuntimeProvider to open EventSource.");
  return eventSource;
}

function Probe({ identity = "production/api" }: { identity?: string }) {
  const runtimeStatus = useRuntimeStatus();
  const { runtime } = useRuntimeService(identity);

  return (
    <output
      data-testid="runtime"
      data-status={runtimeStatus.lensStatus}
      data-containers={runtime ? String(runtime.containers.length) : "none"}
      data-incomplete-containers={String(
        runtimeStatus.incompleteIds.containers.length,
      )}
    />
  );
}

function LensProbe({ organizationSlug }: { organizationSlug: string }) {
  const runtime = useRuntimeLens(organizationSlug);
  return <output data-testid="lens" data-reason={runtime.unreachableReason ?? ""}>{runtime.status}:{runtime.machines.length}</output>;
}

async function renderRuntime(children: ReactNode, seed?: (client: QueryClient) => void) {
  const client = new QueryClient();
  seed?.(client);
  clients.push(client);
  const root = createRootRoute();
  const protectedRoute = createRoute({
    getParentRoute: () => root, id: "_protected",
    beforeLoad: () => ({ session: { session: { id: "session" }, user: { id: "user" } } }),
  });
  const index = createRoute({ getParentRoute: () => protectedRoute, path: "/" });
  const router = createRouter({
    routeTree: root.addChildren([protectedRoute.addChildren([index])]),
    history: createMemoryHistory({ initialEntries: ["/"] }),
  });
  await router.load();
  return render(children, {
    wrapper: ({ children }) => <QueryClientProvider client={client}><RouterContextProvider router={router}>{children}</RouterContextProvider></QueryClientProvider>,
  });
}

async function renderProvider(organizationSlug: string) {
  await renderRuntime(
    <RuntimeProvider organizationSlug={organizationSlug}>
      <Probe />
    </RuntimeProvider>,
  );
  return latestEventSource();
}

const machine: RuntimeMachineRecord = {
  id: "machine-a", name: "edge-a", subnet: null, joinedAt: null, publicIp: null, acceptsIngress: true, endpoints: [],
  acceptsBuilds: true, acceptsServices: true, storage: null, buildConcurrency: null, region: null, labels: {}, effectiveBuildConcurrency: 1,
  building: false, daemonVersion: "0.4.0", capabilities: [], sealing: null, degraded: null, hostPosture: null, membership: "up",
  heard: "answered", unanswered: false, observedContainerCount: 1, observedAt: "2026-11-30T00:00:00.000Z",
};

/** The hub going live with edge-a running one production/api container, and one container it couldn't read. */
function goLive(eventSource: FakeEventSource) {
  eventSource.emit("runtime.status", JSON.stringify({ status: "live" }));
  eventSource.emit("runtime.snapshot", JSON.stringify({
    rows: [
      machineRowOf(machine),
      containerRowOf(containerRow("container-a", "machine-a", "production/api")),
      { kind: "container", key: "container-missing", incomplete: true, row: null },
    ],
    at: "2026-11-30T00:00:00.000Z",
  }));
  eventSource.emit("runtime.ready", "{}");
}

describe("RuntimeProvider", () => {
  it("greys the evidence and reconnects when the stream goes silent or the browser goes offline", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      const eventSource = await renderProvider("runtime-provider-silent");
      act(() => { goLive(eventSource); });
      await vi.waitFor(() => expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe("observed"));

      // Pings keep it live.
      act(() => { vi.advanceTimersByTime(50_000); eventSource.emit("ping", "{}"); vi.advanceTimersByTime(50_000); });
      expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe("observed");
      expect(eventSources).toHaveLength(1);

      // A silent minute: unavailable, and a fresh stream.
      act(() => { vi.advanceTimersByTime(70_000); });
      await vi.waitFor(() => expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe("unavailable"));
      expect(eventSources).toHaveLength(2);

      act(() => { goLive(latestEventSource()); });
      await vi.waitFor(() => expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe("observed"));
      act(() => { window.dispatchEvent(new Event("offline")); });
      await vi.waitFor(() => expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe("unavailable"));
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows the hub's rows once it is ready, and clears them for an unreachable status", async () => {
    const eventSource = await renderProvider("runtime-provider-observed");

    act(() => {
      goLive(eventSource);
    });

    await waitFor(() => {
      const output = screen.getByTestId("runtime");
      expect(output.getAttribute("data-status")).toBe("observed");
      expect(output.getAttribute("data-containers")).toBe("1");
      expect(output.getAttribute("data-incomplete-containers")).toBe("1");
    });

    act(() => {
      eventSource.emit(
        "runtime.status",
        JSON.stringify({ status: "unreachable", reason: "cluster_unreachable" }),
      );
    });

    await waitFor(() => {
      const output = screen.getByTestId("runtime");
      expect(output.getAttribute("data-status")).toBe("unreachable");
      expect(output.getAttribute("data-containers")).toBe("none");
      expect(output.getAttribute("data-incomplete-containers")).toBe("0");
    });
  });

  it.each(["runtime.rows", "error"])("retains the last rows when %s fails", async (eventType) => {
    const eventSource = await renderProvider(`runtime-provider-failure-${eventType}`);

    act(() => {
      goLive(eventSource);
    });
    await waitFor(() => {
      expect(screen.getByTestId("runtime").getAttribute("data-status")).toBe(
        "observed",
      );
    });

    act(() => {
      eventSource.emit(eventType, JSON.stringify({ services: [] }));
    });

    await waitFor(() => {
      const output = screen.getByTestId("runtime");
      expect(output.getAttribute("data-status")).toBe("unavailable");
      expect(output.getAttribute("data-containers")).toBe("1");
    });
  });

  it("shows no servers once Cloud lets go of the cluster, whatever the stream last said", async () => {
    function Release() {
      const released = useClusterReleased();
      return <button type="button" onClick={released}>release</button>;
    }
    await renderRuntime(
      <RuntimeProvider organizationSlug="runtime-provider-released">
        <LensProbe organizationSlug="runtime-provider-released" />
        <Release />
      </RuntimeProvider>,
    );
    const eventSource = latestEventSource();
    act(() => {
      eventSource.emit("runtime.status", JSON.stringify({ status: "unreachable", reason: "awaits_key" }));
    });
    await waitFor(() => expect(screen.getByTestId("lens").textContent).toBe("unreachable:0"));
    expect(screen.getByTestId("lens").getAttribute("data-reason")).toBe("awaits_key");

    act(() => screen.getByRole("button", { name: "release" }).click());

    await waitFor(() => expect(screen.getByTestId("lens").textContent).toBe("no_connection:0"));
    expect(screen.getByTestId("lens").getAttribute("data-reason")).toBe("");
  });

  it("retains each organization's cached observation across switches and connection errors", async () => {
    const view = (organizationSlug: string) => (
      <RuntimeProvider organizationSlug={organizationSlug}>
        <Probe />
        <LensProbe organizationSlug={organizationSlug} />
      </RuntimeProvider>
    );
    const { rerender } = await renderRuntime(view("runtime-switch-a"));
    const firstSource = latestEventSource();
    act(() => goLive(firstSource));
    await waitFor(() => {
      expect(screen.getByTestId("runtime").getAttribute("data-containers")).toBe("1");
    });

    rerender(view("runtime-switch-b"));
    act(() => latestEventSource().emit("error", ""));
    await waitFor(() => {
      const output = screen.getByTestId("runtime");
      expect(output.getAttribute("data-status")).toBe("unavailable");
      expect(output.getAttribute("data-containers")).toBe("none");
      expect(screen.getByTestId("lens").textContent).toBe("unavailable:0");
    });

    rerender(view("runtime-switch-a"));
    act(() => latestEventSource().emit("error", ""));
    await waitFor(() => {
      const output = screen.getByTestId("runtime");
      expect(output.getAttribute("data-status")).toBe("unavailable");
      expect(output.getAttribute("data-containers")).toBe("1");
      expect(output.getAttribute("data-incomplete-containers")).toBe("1");
      expect(screen.getByTestId("lens").textContent).toBe("unavailable:1");
    });
  });

  it("updates the service subscription when its identity changes without remounting", async () => {
    const view = (identity: string) => (
      <RuntimeProvider organizationSlug="runtime-service-switch">
        <Probe identity={identity} />
      </RuntimeProvider>
    );
    const { rerender } = await renderRuntime(view("production/api"));
    act(() => goLive(latestEventSource()));
    await waitFor(() => {
      expect(screen.getByTestId("runtime").getAttribute("data-containers")).toBe("1");
    });
    rerender(view("production/worker"));
    await waitFor(() => {
      expect(screen.getByTestId("runtime").getAttribute("data-containers")).toBe("none");
    });
    rerender(view("production/api"));
    await waitFor(() => {
      expect(screen.getByTestId("runtime").getAttribute("data-containers")).toBe("1");
    });
  });

  it("renders seeded SSR runtime snapshot immediately before any SSE event arrives", async () => {
    await renderRuntime(
      <RuntimeProvider organizationSlug="runtime-ssr-seeded">
        <LensProbe organizationSlug="runtime-ssr-seeded" />
      </RuntimeProvider>,
      (client) => {
        const snapshot: RuntimeSnapshot = {
          status: { status: "live" },
          rows: [machineRowOf(machine), containerRowOf(containerRow("container-a", "machine-a", "production/api"))],
          at: "2026-11-30T00:00:00.000Z",
        };
        client.setQueryData(runtimeSnapshotQueryOptions("runtime-ssr-seeded").queryKey, snapshot);
      },
    );
    // Synchronously observed on first render without emitting any SSE event.
    expect(screen.getByTestId("lens").textContent).toBe("observed:1");
  });
});
