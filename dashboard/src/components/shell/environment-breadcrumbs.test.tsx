// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ConfigQuery, ConfigView, EnvironmentListing } from "@ployz/sdk";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider, useParams } from "@tanstack/react-router";
import { environmentsQuery, projectsQuery, storeViewPrefix } from "#/modules/config-store/store-view.queries";
import * as functions from "#/modules/config-store/store.functions";
import { protectedEnvironmentsQueryOptions } from "#/modules/policy/protection.queries";
import { Crumbs, EnvironmentCrumbs } from "./environment-breadcrumbs";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("scrollTo", () => {});
  Element.prototype.scrollIntoView ??= () => {};
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

function TopBar() {
  const { organizationSlug, projectSlug, environmentSlug } = useParams({ strict: false });
  if (!organizationSlug || !projectSlug || !environmentSlug) return null;
  // Like the shell's: the bar outlives the page.
  return <EnvironmentCrumbs scope={{ kind: "environment", organizationSlug, projectSlug, environmentSlug }} />;
}

const listing = (name: string, extra: Partial<EnvironmentListing> = {}): EnvironmentListing =>
  ({ id: `id-${name}`, name, default: false, copied_from: null, removal: null, merged: false, ...extra });

async function renderAt(path: string, options: { environmentsFail?: boolean } = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false, staleTime: Infinity } } });
  const seed = (query: ConfigQuery, value: ConfigView) =>
    queryClient.setQueryData([...storeViewPrefix("acme"), "session", "user", query], { ok: true, value });
  queryClient.setQueryData(protectedEnvironmentsQueryOptions("acme").queryKey, ["id-production"]);
  seed(projectsQuery(), { view: "projects", projects: [
    { id: "store", name: "store", default_environment: "production", environments: ["fix-web", "pr-142", "pr-146", "production", "staging"] },
    { id: "docs", name: "docs", default_environment: "preview", environments: ["preview", "production"] },
  ] });
  if (options.environmentsFail) queryClient.setQueryData([...storeViewPrefix("acme"), "session", "user", environmentsQuery("store")], { ok: false, refusal: { code: "unavailable", message: "no", details: null } });
  else seed(environmentsQuery("store"), { view: "environments", project: { id: "store", name: "store" }, environments: [
    listing("fix-web", { copied_from: "production" }),
    listing("pr-142", { removal: { kind: "deployment", id: "d", number: 3, status: "running", saved: 0, services: [], ships: [], runner: null, upload: null, remove: true, admitted_by: null, admitted_at: 0, started_at: null, ended_at: null, message: null, push: null, ci: null, held: false, environment_id: "pr-142", in_flight: true, outcome: null } }),
    listing("pr-146", { merged: true }),
    listing("production", { default: true }),
    listing("staging"),
  ] });
  seed(environmentsQuery("docs"), { view: "environments", project: { id: "docs", name: "docs" }, environments: [
    listing("preview", { default: true }), listing("production"),
  ] });
  const root = createRootRoute({ component: Outlet });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", beforeLoad: () => ({ session: { session: { id: "session" }, user: { id: "user" } } }), component: Outlet });
  const organizationRoute = createRoute({ getParentRoute: () => protectedRoute, path: "cloud/$organizationSlug", component: () => <><TopBar /><Outlet /></> });
  const projectGroup = createRoute({ getParentRoute: () => organizationRoute, id: "_project" });
  const environment = createRoute({ getParentRoute: () => projectGroup, path: "$projectSlug/$environmentSlug" });
  const logs = createRoute({ getParentRoute: () => environment, path: "logs", staticData: { section: "logs" } });
  const settings = createRoute({ getParentRoute: () => environment, path: "settings", staticData: { section: "settings" } });
  const organizationGroup = createRoute({ getParentRoute: () => organizationRoute, id: "_org" });
  const organizationHome = createRoute({ getParentRoute: () => organizationGroup, path: "~", staticData: { section: "projects" } });
  const routeTree = root.addChildren([protectedRoute.addChildren([organizationRoute.addChildren([projectGroup.addChildren([environment.addChildren([logs, settings])]), organizationGroup.addChildren([organizationHome])])])]);
  const router = createRouter({ routeTree, history: createMemoryHistory({ initialEntries: [path] }) });
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  await screen.findByRole("button", { name: "Project: store" });
  return {
    router,
    [Symbol.asyncDispose]() {
      cleanup();
      queryClient.clear();
      return Promise.resolve();
    },
  };
}

it("switches project from its crumb, noting the Environment each opens, and keeps the place", async () => {
  await using app = await renderAt("/cloud/acme/store/staging/logs");
  expect(screen.getByRole("button", { name: "Environment: staging" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Project: store" }));
  expect(await screen.findByRole("option", { name: "store, opens production" })).toBeTruthy();
  fireEvent.click(screen.getByRole("option", { name: "docs, opens preview" }));
  await waitFor(() => expect(app.router.state.location.href).toBe("/cloud/acme/docs/preview/logs"));
  expect(await screen.findByRole("button", { name: "Environment: preview" })).toBeTruthy();
});

it("closes the More menu once a project picked in it opens", async () => {
  await using app = await renderAt("/cloud/acme/store/staging/settings");
  fireEvent.click(screen.getByRole("button", { name: "More breadcrumbs" }));
  const menu = await screen.findByRole("dialog", { name: "More breadcrumbs" });
  fireEvent.click(within(menu).getByRole("button", { name: "Project: store" }));
  fireEvent.click(await screen.findByRole("option", { name: "docs, opens preview" }));
  await waitFor(() => expect(app.router.state.location.href).toBe("/cloud/acme/docs/preview/settings"));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "More breadcrumbs" })).toBeNull());
});

it("opens Projects from All projects", async () => {
  await using app = await renderAt("/cloud/acme/store/production/logs");
  fireEvent.click(screen.getByRole("button", { name: "Project: store" }));
  fireEvent.click(await screen.findByRole("option", { name: "All projects" }));
  await waitFor(() => expect(app.router.state.location.href).toBe("/cloud/acme/~"));
});

it("switches between this project's Environments and keeps the place", async () => {
  await using app = await renderAt("/cloud/acme/store/production/logs");
  fireEvent.click(screen.getByRole("button", { name: "Environment: production" }));
  expect(await screen.findByRole("option", { name: "staging" })).toBeTruthy();
  expect(screen.queryByRole("option", { name: "preview, default" })).toBeNull();
  fireEvent.click(screen.getByRole("option", { name: "staging" }));
  await waitFor(() => expect(app.router.state.location.href).toBe("/cloud/acme/store/staging/logs"));
});

it("lists the Project's Environments as the Store does, noting the default, a merged PR Environment and a removal under way", async () => {
  await using _app = await renderAt("/cloud/acme/store/production/logs");
  fireEvent.click(screen.getByRole("button", { name: "Environment: production" }));
  await screen.findByRole("option", { name: "production, default" });
  expect(screen.getAllByRole("option").map((option) => option.getAttribute("aria-label") ?? option.textContent)).toEqual([
    "fix-web", "pr-142, deleting", "pr-146, merged", "production, default", "staging", "New environment",
  ]);
});

it("opens New environment as a Copy of the current Environment, offering none being deleted", async () => {
  await using _app = await renderAt("/cloud/acme/store/staging/logs");
  fireEvent.click(screen.getByRole("button", { name: "Environment: staging" }));
  fireEvent.click(await screen.findByRole("option", { name: "New environment" }));
  const dialog = within(await screen.findByRole("dialog", { name: "New environment" }));
  expect(dialog.getByRole<HTMLSelectElement>("combobox", { name: "Environment to copy" }).value).toBe("staging");
  expect(dialog.getAllByRole("option").map((option) => option.textContent)).toEqual(["fix-web", "pr-146", "production", "staging"]);
});

it("keeps every crumb but the last two in a More menu", async () => {
  const root = createRootRoute({ component: () => <Crumbs items={[<a key="a" href="/a">First</a>, <a key="b" href="/b">Second</a>, <a key="c" href="/c">Third</a>]} /> });
  render(<RouterProvider router={createRouter({ routeTree: root, history: createMemoryHistory() })} />);
  fireEvent.click(await screen.findByRole("button", { name: "More breadcrumbs" }));
  const menu = await screen.findByRole("dialog", { name: "More breadcrumbs" });
  expect(within(menu).getAllByRole("link").map((link) => link.textContent)).toEqual(["First"]);
});

it("marks a Protected Environment beside its crumb, and no other", async () => {
  await using _app = await renderAt("/cloud/acme/store/production/logs");
  expect(screen.getByText("Protected")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Environment: production" }));
  fireEvent.click(await screen.findByRole("option", { name: "staging" }));
  await screen.findByRole("button", { name: "Environment: staging" });
  expect(screen.queryByText("Protected")).toBeNull();
});

it("offers a retry in the Environment switcher when its Store read failed, and lists them once it answers", async () => {
  // SAFETY: the mock answers the one read this test makes.
  vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: { view: "environments", project: { id: "store", name: "store" }, environments: [listing("production", { default: true }), listing("staging")] } } as never);
  await using _app = await renderAt("/cloud/acme/store/production/logs", { environmentsFail: true });
  fireEvent.click(screen.getByRole("button", { name: "Environment: production" }));
  fireEvent.click(await screen.findByRole("button", { name: "Could not load projects. Retry" }));
  expect(await screen.findByRole("option", { name: "staging" })).toBeTruthy();
});
