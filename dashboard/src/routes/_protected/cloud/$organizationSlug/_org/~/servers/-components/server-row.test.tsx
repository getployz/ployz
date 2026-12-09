// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { NamedRegion } from "@ployz/sdk";
import { serverStatus } from "#/modules/machines/server-status";
import type { Server } from "#/modules/machines/use-servers";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import type { ServerUpgradeLine } from "#/modules/server-upgrade/server-upgrade";
import { ServerRow, serverRowState } from "./server-row";

beforeEach(() => {
  // Narrow list: the meter cell is hidden and never reads, so these rows show only what the Runtime says.
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly report: ResizeObserverCallback) {}
    observe() { this.report([{ contentRect: { width: 0 } } as ResizeObserverEntry], this as never); }
    disconnect() {}
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function server(input: { membership?: RuntimeMachineRecord["membership"]; services?: string[]; storage?: RuntimeMachineRecord["storage"]; acceptsBuilds?: boolean; acceptsServices?: boolean; sealing?: RuntimeMachineRecord["sealing"]; region?: string | null } = {}): Server {
  const machine: RuntimeMachineRecord = {
    id: "1".repeat(32), name: "fsn-1", subnet: null, joinedAt: null, publicIp: null, acceptsIngress: true, endpoints: [], acceptsBuilds: input.acceptsBuilds ?? false,
    acceptsServices: input.acceptsServices ?? true, storage: input.storage === undefined ? "pool" : input.storage, buildConcurrency: null, region: input.region ?? null, labels: {}, effectiveBuildConcurrency: 1, building: false,
    daemonVersion: "0.3.0-beta.2", capabilities: [], sealing: input.sealing ?? null, degraded: null, membership: input.membership ?? "up", heard: "answered", unanswered: false, observedContainerCount: 0, observedAt: "2026-10-14T00:00:00Z",
  };
  const services = (input.services ?? []).map((name) => ({
    identity: `shop/${name}`, name, namespace: "shop", machineIds: new Set([machine.id]), global: false,
  }));
  return { machine, name: machine.name, status: serverStatus(machine), services };
}

async function row(shown: Server, upgrade: ServerUpgradeLine = null, regions: readonly NamedRegion[] = []) {
  const root = createRootRoute({ component: () => <ServerRow organizationSlug="acme" server={shown} regions={regions} upgrade={upgrade} stale={false} /> });
  const router = createRouter({ routeTree: root, history: createMemoryHistory({ initialEntries: ["/"] }) });
  const queryClient = new QueryClient();
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  return screen.findByRole("link");
}

it("shows nothing about a healthy Server beyond its name and what runs there, and tells a screen reader it is online", async () => {
  const link = await row(server({ services: ["api", "web"] }));
  expect(link.textContent).toBe("fsn-1apiwebOnline");
  expect(link.querySelector(".sr-only")?.textContent).toBe("Online");
  expect(link.getAttribute("href")).toBe(`/cloud/acme/~/servers/${"1".repeat(32)}`);
});

it("shows a Server's region by its name, in any case, its label where no region has it, and nothing without one", async () => {
  const regions = [{ key: "default", name: "Falkenstein" }, { key: "syd", name: "Sydney" }];
  expect((await row(server({ services: ["api"], region: "default" }), null, regions)).textContent).toBe("fsn-1apiFalkensteinOnline");
  cleanup();
  expect((await row(server({ services: ["api"], region: "SYD" }), null, regions)).textContent).toBe("fsn-1apiSydneyOnline");
  cleanup();
  expect((await row(server({ services: ["api"], region: "eu_west" }), null, regions)).textContent).toBe("fsn-1apieu_westOnline");
  cleanup();
  expect((await row(server({ services: ["api"] }), null, regions)).textContent).toBe("fsn-1apiOnline");
});

it("says a Server without Services has none, not that it is idle, and that a Docker-only Server takes no volumes", async () => {
  expect((await row(server({ acceptsBuilds: true }))).textContent).toBe("fsn-1No servicesOnline");
  cleanup();
  expect((await row(server({ acceptsBuilds: true, acceptsServices: false }))).textContent).toBe("fsn-1Only runs buildsOnline");
  cleanup();
  expect((await row(server({ storage: "stateless" }))).textContent).toBe("fsn-1No servicesDocker onlyOnline");
  cleanup();
  expect((await row(server({ storage: null, services: ["api", "web", "worker", "cron", "mail"] }))).textContent).toBe("fsn-1apiwebworker+2Volume support unknownOnline");
});

it("names the state that needs someone", async () => {
  expect((await row(server({ membership: "down", services: ["api"] }))).textContent).toBe("fsn-1apiOffline");
  cleanup();
  expect((await row(server({ services: ["api"] }), { kind: "upgrading", target: "0.3.0" })).textContent).toBe("fsn-1apiUpgrading");
  cleanup();
  expect((await row(server({ services: ["api"] }), { kind: "behind", release: "0.3.0", canUpgrade: true })).textContent).toBe("fsn-1apiOnline");
});

it("says a Server needs access only where it lacks its Cluster's Sealing Key", async () => {
  expect((await row(server({ services: ["api"], sealing: { kind: "needs_access" } }))).textContent).toBe("fsn-1apiNeeds accessOnline");
  cleanup();
  expect((await row(server({ services: ["api"], sealing: { kind: "held", public_key: `${"A".repeat(43)}=` } }))).textContent).toBe("fsn-1apiOnline");
  cleanup();
  expect((await row(server({ services: ["api"] }))).textContent).toBe("fsn-1apiOnline");
});

it("keeps a Server quiet on its row while its Cluster's Sealing Key awaits a recovery code", async () => {
  const awaiting = server({ services: ["api"], sealing: { kind: "awaits_recovery", public_key: `${"A".repeat(43)}=` } });
  expect((await row(awaiting)).textContent).toBe("fsn-1apiOnline");
});

it("lets a running upgrade explain the Server, and offline outrank a failed one", () => {
  const failed: ServerUpgradeLine = { kind: "failed", target: "0.3.0", outcome: "failed", nothingChanged: true, details: null, canRetry: true };
  expect(serverRowState("offline", { kind: "upgrading", target: "0.3.0" })).toBe("upgrading");
  expect(serverRowState("offline", failed)).toBe("offline");
  expect(serverRowState("unknown", null)).toBe("unknown");
  expect(serverRowState("online", failed)).toBe("upgrade-failed");
  expect(serverRowState("building", null)).toBe("building");
  expect(serverRowState("online", { kind: "when-back", release: "0.3.0" })).toBe("online");
  expect(serverRowState("online", { kind: "queued", target: "0.3.0" })).toBe("queued");
  expect(serverRowState("offline", { kind: "queued", target: "0.3.0" })).toBe("queued");
  expect(serverRowState("online", { kind: "skipped", target: "0.3.0", reason: "busy", canRetry: true })).toBe("upgrade-skipped");
  expect(serverRowState("online", { kind: "skipped", target: "0.3.0", reason: "stopped", canRetry: true })).toBe("online");
});
