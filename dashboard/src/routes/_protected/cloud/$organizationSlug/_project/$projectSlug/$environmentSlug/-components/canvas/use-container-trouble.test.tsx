// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { CrashMarker, EnvironmentMarkers, MetricRead } from "#/modules/metrics/metrics";
import * as functions from "#/modules/metrics/metrics.functions";
import { environmentMarkersQueryOptions } from "#/modules/metrics/metrics.queries";
import { machineId } from "#/test/ids";
import { useContainerTrouble } from "./use-container-trouble";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const MINUTE = 60_000;
const scope = { organizationSlug: "acme", environmentId: "env" };
const machine = machineId("a");

const oomAt = (at: number): CrashMarker => ({ kind: "oom", at, machine, replica: "web-1" });
const exitAt = (at: number): CrashMarker => ({ kind: "exit", at, machine, replica: "web-1", exitCode: 1 });
const readWith = (first: CrashMarker, ...rest: CrashMarker[]): Extract<MetricRead<EnvironmentMarkers>, { type: "history" }> => {
  const last = rest.at(-1) ?? first;
  return {
    type: "history",
    window: { from: first.at - MINUTE, to: last.at + MINUTE },
    at: last.at,
    history: {
      web: { stepMs: 60 * MINUTE, points: [], servers: [{ machine, points: [], gaps: [], markers: [first, ...rest] }] },
    },
  };
};

function render(read: MetricRead<EnvironmentMarkers>, updatedAt: number) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(environmentMarkersQueryOptions(scope).queryKey, read, { updatedAt });
  const failed = vi.spyOn(functions, "readEnvironmentMarkersServerFn").mockRejectedValue(new Error("unavailable"));
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  return { failed, ...renderHook(() => useContainerTrouble(scope, "web"), { wrapper }) };
}

it("shows only its own Service's markers from the Environment's read", () => {
  const now = Date.now();
  const { history, ...read } = readWith(oomAt(now - MINUTE));
  const { result } = render({ ...read, history: { api: history["web"] ?? { stepMs: 0, points: [], servers: [] } } }, now);
  expect(result.current).toBeNull();
});

it("drops a cached OOM from over an hour ago when the read that would replace it fails", async () => {
  const now = Date.now();
  const { result, failed } = render(readWith(oomAt(now - 150 * MINUTE)), now - 150 * MINUTE);
  await waitFor(() => expect(failed).toHaveBeenCalled());
  expect(result.current).toBeNull();
});

it("shows a fresh OOM, then drops it an hour after it happened without another read", () => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  const now = Date.now();
  const { result } = render(readWith(oomAt(now - 30 * MINUTE)), now);
  expect(result.current).toBe("OOM");
  act(() => vi.advanceTimersByTime(29 * MINUTE));
  expect(result.current).toBe("OOM");
  act(() => vi.advanceTimersByTime(2 * MINUTE));
  expect(result.current).toBeNull();
});

it("shows Restarting for a replica that crashed twice, then drops it ten minutes after its latest crash without another read", () => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  const now = Date.now();
  const { result } = render(readWith(exitAt(now - 8 * MINUTE), exitAt(now - 6 * MINUTE)), now);
  expect(result.current).toBe("Restarting");
  const minutes = (count: number) => {
    for (let minute = 0; minute < count; minute++) act(() => vi.advanceTimersByTime(MINUTE));
  };
  minutes(3);
  expect(result.current).toBe("Restarting");
  minutes(2);
  expect(result.current).toBeNull();
});
