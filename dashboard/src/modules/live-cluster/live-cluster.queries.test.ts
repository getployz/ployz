// @vitest-environment jsdom

import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryObserver } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Fleet } from "./live-cluster";
import { clusterNameQuery, deployHistoryQuery, liveNamespaceQuery } from "./live-cluster.queries";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

const NAMESPACE = "shop--prod";
const fleetOf = (containers: () => readonly { kind: string; namespace: string }[], settled: boolean) => {
  const machine = { call: async (command: string) => command === "list_containers" ? { containers: containers() } : {} } as Machine;
  return new Fleet([{ id: "one", name: "one", region: null, machine, problem: null }], null, settled, "visit");
};

it("keeps the page while a grown Fleet is read, and doesn't hammer Servers whose read keeps failing", async () => {
  let reads = 0;
  // A copy without a spec, which no read gets past.
  const failing = fleetOf(() => { reads += 1; return [{ kind: "service_container", namespace: NAMESPACE }]; }, true);
  const observer = new QueryObserver(new QueryClient({ defaultOptions: { queries: { retry: false } } }), liveNamespaceQuery(fleetOf(() => [], false), NAMESPACE));
  const stop = observer.subscribe(() => {});
  await vi.advanceTimersByTimeAsync(100);
  observer.setOptions(liveNamespaceQuery(failing, NAMESPACE));
  expect(observer.getCurrentResult().data).toMatchObject({ namespace: NAMESPACE, services: [] });
  await vi.advanceTimersByTimeAsync(20_000);
  expect(reads).toBeGreaterThan(0);
  expect(reads).toBeLessThan(6);
  stop();
});

it("reads what the other Servers know while the first one hangs", async () => {
  const server = (name: string, call: Machine["call"]) => ({ id: name, name, region: null, problem: null, machine: { call } as Machine });
  const fleet = new Fleet([
    server("hung", () => new Promise(() => {})),
    server("up", async (command) => command === "read_cluster_name" ? { name: "shop" } : { deploys: [{ at: 1, outcome: { outcome: "started", container_id: "c" } }] }),
  ], null);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const read = Promise.all([client.fetchQuery(clusterNameQuery(fleet)), client.fetchQuery(deployHistoryQuery(fleet, "web"))]);
  const answered = vi.fn();
  void read.then(answered);
  await vi.advanceTimersByTimeAsync(15_000);
  expect(answered).toHaveBeenCalledWith(["shop", { deploys: [{ at: 1, outcome: { outcome: "started", container_id: "c" }, server: "up" }], silent: ["hung"] }]);
});
