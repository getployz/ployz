// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, render, screen } from "@testing-library/react";
import type { MachineId } from "@ployz/sdk";
import { afterEach, expect, it, vi } from "vitest";
import * as functions from "#/modules/metrics/metrics.functions";
import { serverServiceUsageKey, type ServerServiceUsageRead } from "#/modules/metrics/metrics";
import { serverServiceUsageQueryOptions } from "#/modules/metrics/metrics.queries";
import { NOW_RANGE } from "./server-now";
import { ServiceUsage } from "./service-usage";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const SYD_1 = "1".repeat(32) as MachineId;
const HOUR = 3_600_000;
const options = serverServiceUsageQueryOptions("acme", SYD_1, NOW_RANGE);

function readAt(to: number): ServerServiceUsageRead {
  return {
    type: "services",
    window: { from: to - 300_000, to },
    at: to,
    stepMs: 10_000,
    services: {
      [serverServiceUsageKey("shop", "api")]: [{ at: to - 10_000, cpu: 0.37, memory: 2_000_000 }],
      [serverServiceUsageKey("shop", "web")]: [{ at: to - 10_000, cpu: 0.12, memory: 1_000_000 }],
    },
  };
}

function show(read: ServerServiceUsageRead, landedAt: number) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(options.queryKey, read, { updatedAt: landedAt });
  render(
    <QueryClientProvider client={client}>
      <ServiceUsage organizationSlug="acme" server={{ id: SYD_1, name: "syd-1" }} namespace="shop" name="api" />
    </QueryClientProvider>,
  );
  return client;
}

it("drops the Service's usage when a refresh fails", async () => {
  const reads = vi.spyOn(functions, "readServerServiceUsageServerFn").mockRejectedValue(new Error("unreachable"));
  const client = show(readAt(Date.now()), Date.now());
  expect(screen.getByText("37% CPU · 2 MB")).toBeTruthy();

  await act(() => client.refetchQueries({ queryKey: options.queryKey }));
  expect(reads).toHaveBeenCalled();
  expect(await screen.findByText("–")).toBeTruthy();
  expect(screen.queryByText(/CPU/)).toBeNull();
});

it("doesn't call an hour-old cached read current while its refresh is out", () => {
  vi.spyOn(functions, "readServerServiceUsageServerFn").mockReturnValue(new Promise(() => {}) as never);
  show(readAt(Date.now() - HOUR), Date.now() - HOUR);
  expect(screen.getByText("–")).toBeTruthy();
  expect(screen.queryByText(/CPU/)).toBeNull();
});

it("shares one batched read across multiple Service rows on the same Server", async () => {
  const reads = vi.spyOn(functions, "readServerServiceUsageServerFn").mockResolvedValue(readAt(Date.now()));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <ServiceUsage organizationSlug="acme" server={{ id: SYD_1, name: "syd-1" }} namespace="shop" name="api" />
      <ServiceUsage organizationSlug="acme" server={{ id: SYD_1, name: "syd-1" }} namespace="shop" name="web" />
    </QueryClientProvider>,
  );
  expect(await screen.findByText("37% CPU · 2 MB")).toBeTruthy();
  expect(await screen.findByText("12% CPU · 1 MB")).toBeTruthy();
  expect(reads).toHaveBeenCalledTimes(1);
});
