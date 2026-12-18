// @vitest-environment jsdom
import { focusManager, QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { sourcesOf } from "#/collections/change-sources";
import { getCanvasPositionsCollection } from "#/collections/collections";
import { orgStoreOptions } from "#/collections/org-store";
import { createChangeCollection, preloadCollection } from "#/collections/query-collection";
import * as readFunctions from "#/collections/read.functions";
import type { OrgStoreBatchRead } from "#/collections/read.contract";
import { orgStoreSeed, orgStoreTableNames, subscribeOrgStoreTables } from "#/test/org-store-tables";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  focusManager.setFocused(undefined);
});

describe("API node collections", () => {
  it("isolates node collections by authenticated scope", () => {
    const scope = { queryClient: new QueryClient(), sessionId: "session", userId: "user" };
    const collection = getCanvasPositionsCollection("acme", scope);
    expect(getCanvasPositionsCollection("acme", scope)).toBe(collection);
    expect(getCanvasPositionsCollection("other-org", scope)).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, sessionId: "other-session" })).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, userId: "other-user" })).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, queryClient: new QueryClient() })).not.toBe(collection);
  });

  it("feeds every Org Store table from the change log and runs no timer", async () => {
    for (const name of orgStoreTableNames) expect(sourcesOf(name), name).not.toEqual([]);

    vi.useFakeTimers();
    const scope = { queryClient: new QueryClient(), sessionId: "session", userId: "user" };
    for (const table of orgStoreTableNames) scope.queryClient.setQueryData(["collections", "session", "user", "acme", table], orgStoreSeed([]));
    let reads = 0;
    scope.queryClient.getQueryCache().subscribe((event) => {
      if (event.type === "updated" && event.action.type === "fetch") reads += 1;
    });
    const active = subscribeOrgStoreTables("acme", scope);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(reads).toBe(0);
    for (const subscription of active) subscription.unsubscribe();
  });

  it("batches initial Org Store load in one round trip and skips individual table fetches", async () => {
    const client = new QueryClient();
    const scope = { queryClient: client, sessionId: "session", userId: "user" };
    const empty = { full: true as const, rows: [], cursor: "org-1.42" };
    const batchResult: OrgStoreBatchRead = {
      environment_canvas_node_position: empty,
      environment_canvas_group: empty,
      organization_enrollment: empty,
      organization_cluster_domain: empty,
      organization_cluster_name: empty,
      organization_server_upgrades: empty,
      organization_support_access: empty,
      organization_setup: empty,
    };
    const batchSpy = vi.spyOn(readFunctions, "readOrgStoreBatchServerFn").mockResolvedValue(batchResult);
    const singleSpy = vi.spyOn(readFunctions, "readCollectionServerFn");

    await client.ensureQueryData(orgStoreOptions("acme", scope));

    expect(batchSpy).toHaveBeenCalledTimes(1);
    expect(batchSpy).toHaveBeenCalledWith({ data: { organizationSlug: "acme", userId: "user" } });
    expect(singleSpy).not.toHaveBeenCalled();

    // A second readiness run with all tables cached skips the batch request too.
    await client.fetchQuery({ ...orgStoreOptions("acme", scope), staleTime: 0 });
    expect(batchSpy).toHaveBeenCalledTimes(1);
    expect(singleSpy).not.toHaveBeenCalled();
    client.clear();
  });

  it("does not refetch SSE-pushed change collections on window focus", async () => {
    vi.useFakeTimers();
    focusManager.setFocused(true);
    const client = new QueryClient();
    client.mount();
    const read = vi.fn(async () => ({ full: true as const, rows: [{ id: "a" }], cursor: "org-1.1" }));
    const collection = createChangeCollection({
      queryClient: client,
      queryKey: ["collections", "session", "user", "acme", "focus-test"],
      getKey: (row: { id: string }) => row.id,
      read,
    });
    const active = collection.subscribeChanges(() => {});
    await preloadCollection(collection);
    expect(read).toHaveBeenCalledTimes(1);

    focusManager.setFocused(false);
    focusManager.setFocused(true);
    await vi.advanceTimersByTimeAsync(100);
    expect(read).toHaveBeenCalledTimes(1);

    active.unsubscribe();
    await collection.cleanup();
    client.unmount();
    client.clear();
  });
});
