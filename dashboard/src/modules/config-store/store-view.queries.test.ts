import { QueryClient, QueryObserver } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import * as functions from "./store.functions";
import { dropHiddenRefusals, environmentsQuery, projectsQuery, seedStoreViews, storeViewOptions, storeViewPrefix } from "./store-view.queries";

afterEach(() => {
  vi.restoreAllMocks();
});

const key = (organizationSlug: string, project: string) =>
  [...storeViewPrefix(organizationSlug), "session", "user", environmentsQuery(project)] as const;
const notFound = { ok: false, refusal: { code: "not_found", message: "No Project named shop", details: {} } };

it("drops the hidden views that answered a refusal, and keeps the rest", () => {
  const client = new QueryClient();
  client.setQueryData(key("acme", "shop"), notFound);
  client.setQueryData(key("acme", "store"), { ok: true, value: { environments: [] } });
  client.setQueryData(key("acme", "blog"), notFound);
  client.setQueryData(key("other", "shop"), notFound);
  // Shown: its refusal is what the page shows now, and the page rereads it itself.
  const shown = new QueryObserver(client, { queryKey: key("acme", "blog"), enabled: false });
  const unsubscribe = shown.subscribe(() => {});

  dropHiddenRefusals(client, "acme");

  expect(client.getQueryData(key("acme", "shop"))).toBeUndefined();
  expect(client.getQueryData(key("acme", "store"))).toEqual({ ok: true, value: { environments: [] } });
  expect(client.getQueryData(key("acme", "blog"))).toEqual(notFound);
  expect(client.getQueryData(key("other", "shop"))).toEqual(notFound);
  unsubscribe();
});

it("batches 2+ uncached store views into one request, skips unavailable refusals, and respects keepNewer", async () => {
  const client = new QueryClient();
  const scope = { queryClient: client, sessionId: "session", userId: "user" };
  const q1 = projectsQuery();
  const q2 = environmentsQuery("shop");
  const q3 = environmentsQuery("blog");

  const batchSpy = vi.spyOn(functions, "readStoreViewsBatchServerFn").mockResolvedValue([
    { ok: true, value: { view: "projects", projects: [] } },
    { ok: false, refusal: { code: "unavailable", message: "Store busy", details: null } },
    { ok: true, value: { view: "environments", environments: [{ id: "env-1", name: "production" }] } },
  ] as never);
  const singleSpy = vi.spyOn(functions, "readStoreViewServerFn");

  await seedStoreViews("acme", scope, [q1, q2, q3]);

  expect(batchSpy).toHaveBeenCalledTimes(1);
  expect(batchSpy).toHaveBeenCalledWith({ data: { organizationSlug: "acme", queries: [q1, q2, q3] } });
  expect(singleSpy).not.toHaveBeenCalled();
  expect(client.getQueryData(storeViewOptions("acme", scope, q1).queryKey)).toEqual({ ok: true, value: { view: "projects", projects: [] } });
  // Unavailable refusals are not seeded so the view retries normally when read.
  expect(client.getQueryData(storeViewOptions("acme", scope, q2).queryKey)).toBeUndefined();
  expect(client.getQueryData(storeViewOptions("acme", scope, q3).queryKey)).toEqual({
    ok: true,
    value: { view: "environments", environments: [{ id: "env-1", name: "production" }] },
  });

  // When only 1 uncached view remains, fall back to the single-view prefetch.
  singleSpy.mockResolvedValue({ ok: true, value: { view: "environments", environments: [] } } as never);
  await seedStoreViews("acme", scope, [q1, q2, q3]);
  expect(batchSpy).toHaveBeenCalledTimes(1);
  expect(singleSpy).toHaveBeenCalledTimes(1);
});

it("swallows batch read failures in seedStoreViews so prefetch never throws", async () => {
  const client = new QueryClient();
  const scope = { queryClient: client, sessionId: "session", userId: "user" };
  vi.spyOn(functions, "readStoreViewsBatchServerFn").mockRejectedValue(new Error("network down"));

  await expect(seedStoreViews("acme", scope, [projectsQuery(), environmentsQuery("shop")])).resolves.toBeUndefined();
});
