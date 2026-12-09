// @vitest-environment jsdom
import { QueryClient, environmentManager, hashKey } from "@tanstack/react-query";
import { createMemoryHistory, createRootRouteWithContext, createRoute, createRouter } from "@tanstack/react-router";
import { afterEach, expect, it, vi } from "vitest";
import { orgStoreOptions } from "#/collections/org-store";
import { getDbClient } from "#/collections/scope";
import { organizationKeys } from "#/modules/organization/organization-state.queries";
import { Route } from "./route";

afterEach(() => { vi.restoreAllMocks(); });

function setup(server: boolean) {
  vi.spyOn(environmentManager, "isServer").mockReturnValue(server);
  let resolve!: (value: boolean) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<boolean>((yes, no) => { resolve = yes; reject = no; });
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const scope = { queryClient, sessionId: "session", userId: "user" };
  queryClient.setQueryData(organizationKeys.state("acme"), { activeOrganization: { id: "org", slug: "acme", name: "Acme" }, organizations: [] });
  const options = orgStoreOptions("acme", scope);
  // Seed an in-flight Org Store read through the real Query cache; the loader must share it.
  const request = queryClient.fetchQuery({ ...options, queryFn: () => promise });
  const context = { queryClient, session: { session: { id: "session" }, user: { id: "user" } } };
  const root = createRootRouteWithContext<typeof context>()();
  const route = createRoute({ ...(Route.options as object), id: undefined, path: "/$organizationSlug", getParentRoute: () => root });
  const router = createRouter({ routeTree: root.addChildren([route]), context,
    history: createMemoryHistory({ initialEntries: ["/acme"] }), isServer: server });
  return { resolve, reject, request, router, queryClient, options, async dispose() {
    await getDbClient(queryClient).cleanup();
    queryClient.clear();
  } };
}

it("waits for the Org Store during SSR", async () => {
  const test = setup(true);
  // Resolves when the loader asks for the Org Store, however long a busy worker takes to get there.
  const asked = new Promise<void>((done) => {
    const ensureQueryData = test.queryClient.ensureQueryData.bind(test.queryClient);
    vi.spyOn(test.queryClient, "ensureQueryData").mockImplementation((options) => {
      if (hashKey(options.queryKey) === hashKey(test.options.queryKey)) done();
      return ensureQueryData(options);
    });
  });
  let complete = false;
  const ready = test.router.load().then(() => { complete = true; });
  await asked;
  // oxlint-disable-next-line anti-slop/no-real-time-wait-in-tests -- yields one task, not the clock: a loader that didn't wait has finished by then.
  await new Promise((next) => setTimeout(next, 0));
  expect(complete).toBe(false);
  test.resolve(true);
  await ready;
  expect(complete).toBe(true);
  await test.dispose();
});

it("commits client navigation while the Org Store loads and reuses it once warm", async () => {
  const test = setup(false);
  await test.router.load();
  expect(test.queryClient.getQueryState(test.options.queryKey)?.status).toBe("pending");
  test.resolve(true);
  await test.request;
  await test.router.load();
  expect(test.queryClient.getQueryData(test.options.queryKey)).toBe(true);
  await test.dispose();
});

it("preserves Org Store failures for the shell's content boundary", async () => {
  const test = setup(false);
  await test.router.load();
  const failure = expect(test.request).rejects.toThrow("Read failed");
  test.reject(new Error("Read failed"));
  await failure;
  expect(test.queryClient.getQueryState(test.options.queryKey)?.status).toBe("error");
  await test.dispose();
});
