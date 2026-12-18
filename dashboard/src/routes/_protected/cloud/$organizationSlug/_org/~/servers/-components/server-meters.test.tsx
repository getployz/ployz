// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { serverStatus } from "#/modules/machines/server-status";
import * as functions from "#/modules/metrics/metrics.functions";
import * as model from "#/modules/metrics/metrics-model";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { ServerMeters } from "./server-meters";
import * as now from "./server-now";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const readOrganizationServerMeters = () => vi.spyOn(functions, "readOrganizationServerMetersServerFn").mockReturnValue(new Promise(() => {}) as never);

/** The list's container query shows the meter cell (some width) or hides it (none). */
function viewport({ wide }: { wide: boolean }) {
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly report: ResizeObserverCallback) {}
    observe() { this.report([{ contentRect: { width: wide ? 304 : 0 } } as ResizeObserverEntry], this as never); }
    disconnect() {}
  });
}

function machineFixture(id: string, name: string, membership: RuntimeMachineRecord["membership"]): RuntimeMachineRecord {
  return {
    id, name, subnet: null, joinedAt: null, publicIp: null, acceptsIngress: true, endpoints: [], acceptsBuilds: true, acceptsServices: true, storage: "pool",
    buildConcurrency: null, region: null, labels: {}, effectiveBuildConcurrency: 1, building: false, daemonVersion: "0.3.0", capabilities: [], sealing: null, degraded: null, hostPosture: null, membership, heard: "answered", unanswered: false,
    observedContainerCount: 0, observedAt: "2026-10-12T00:00:00Z",
  };
}

function showRow(membership: RuntimeMachineRecord["membership"]) {
  const machine = machineFixture("1".repeat(32), "syd-1", membership);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const view = render(
    <QueryClientProvider client={client}>
      <ServerMeters organizationSlug="acme" server={{ machine, name: machine.name, status: serverStatus(machine) }} />
    </QueryClientProvider>,
  );
  return { ...view, client };
}

it("shows nothing for an offline Server and never dials it", () => {
  const reads = readOrganizationServerMeters();
  viewport({ wide: true });
  expect(showRow("down").container.textContent).toBe("");
  expect(reads).not.toHaveBeenCalled();
});

it("shows nothing while the read is pending or after it fails", async () => {
  viewport({ wide: true });
  readOrganizationServerMeters();
  expect(showRow("up").container.textContent).toBe("");
  cleanup();

  vi.spyOn(functions, "readOrganizationServerMetersServerFn").mockRejectedValue(new Error("boom"));
  const { container, client } = showRow("up");
  await waitFor(() => expect(client.getQueryCache().getAll()[0]?.state.status).toBe("error"));
  expect(container.textContent).toBe("");
  expect(screen.queryByText(/answer|readings|Upgrade/)).toBeNull();
});

it("reads an online Server only when its meters show, and shares one batched read across rows", () => {
  const reads = readOrganizationServerMeters();
  viewport({ wide: false });
  showRow("up");
  expect(reads).not.toHaveBeenCalled();
  cleanup();

  viewport({ wide: true });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const m1 = machineFixture("1".repeat(32), "syd-1", "up");
  const m2 = machineFixture("2".repeat(32), "fra-1", "up");
  render(
    <QueryClientProvider client={client}>
      <ServerMeters organizationSlug="acme" server={{ machine: m1, name: m1.name, status: serverStatus(m1) }} />
      <ServerMeters organizationSlug="acme" server={{ machine: m2, name: m2.name, status: serverStatus(m2) }} />
    </QueryClientProvider>,
  );
  expect(reads).toHaveBeenCalledTimes(1);
});

it("shows CPU and memory, and stays empty when only a disk reading is fresh", async () => {
  viewport({ wide: true });
  vi.spyOn(functions, "readOrganizationServerMetersServerFn").mockResolvedValue({
    type: "servers",
    window: { from: 0, to: 1000 },
    at: 1000,
    servers: { ["1".repeat(32)]: {} as never },
  } as never);
  vi.spyOn(model, "serverMetrics").mockReturnValue({} as never);
  const reads = vi.spyOn(now, "serverNow").mockReturnValue({ type: "meters", cpu: 0.47, memory: null, disk: null });
  const shown = showRow("up");
  await screen.findByText("CPU");
  expect(shown.container.textContent).toMatch(/^CPU47%.*Memory–$/);
  cleanup();

  reads.mockReturnValue({ type: "meters", cpu: null, memory: null, disk: { used: 23, total: 100 } });
  const { container, client } = showRow("up");
  await waitFor(() => expect(client.getQueryCache().getAll()[0]?.state.status).toBe("success"));
  expect(container.textContent).toBe("");
});
