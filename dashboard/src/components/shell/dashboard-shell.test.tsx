// @vitest-environment jsdom
import { orgStoreOptions } from "#/collections/org-store";
import { orgStoreSeed, orgStoreTableNames } from "#/test/org-store-tables";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { Fragment } from "react";
import { cleanStores } from "nanostores";
import { getDbClient } from "#/collections/scope";
import { hashKey, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRoute, createRouter, Outlet, RouterProvider } from "@tanstack/react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DashboardShell } from "./dashboard-shell";
import type { DashboardScope } from "./dashboard-navigation-model";
import { ThemeProvider } from "../theme-provider";
import { authClient } from "#/auth/auth-client";
import type { AuthSession } from "#/auth/auth";
import { Route as RootRoute } from "#/routes/__root";
import { organizationKeys } from "#/modules/organization/organization-state.queries";
import { failOnMountedStore, failOnRenderAfterTest } from "#/test/window-teardown";

// Better Auth captures fetch when the client is created.
const transport = vi.hoisted(() => {
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  return fetch;
});

const clients: QueryClient[] = [];
const scrollSelector = '[data-scroll-restoration-id="wireframe-content"]';
const originalScrollTo = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTo");
const testSession: NonNullable<AuthSession> = {
  session: { id: "test-session", userId: "test-user" },
  user: { id: "test-user", name: "Test User", email: "test@example.com" },
};
let savedSession: NonNullable<AuthSession>;
beforeEach(() => {
  savedSession = structuredClone(testSession);
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} }));
  transport.mockImplementation(async () => Response.json(savedSession));
  const session = authClient.$store.atoms["session"];
  if (!session) throw new Error("Auth session store unavailable");
  session.set({ ...session.get(), data: savedSession, error: null, isPending: false, isRefetching: false });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("scrollTo", () => {});
  Object.defineProperty(HTMLElement.prototype, "scrollTo", {
    configurable: true,
    value({ top = 0, left = 0 }: ScrollToOptions) { this.scrollTop = top; this.scrollLeft = left; },
  });
});
failOnMountedStore("Better Auth session", () => authClient.$store.atoms["session"]);
failOnRenderAfterTest();
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  cleanStores(authClient.$store.atoms["session"]);
  document.cookie = "theme=; path=/; max-age=0";
  document.documentElement.classList.remove("light", "dark", "system");
  document.documentElement.style.removeProperty("color-scheme");
  for (const client of clients.splice(0)) client.clear();
  vi.clearAllMocks(); vi.unstubAllGlobals();
  if (originalScrollTo) Object.defineProperty(HTMLElement.prototype, "scrollTo", originalScrollTo);
  else Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
});

async function show({ orgStore = "ready", scope = "environment", billingEnabled = false, path = "/cloud/acme/store/production/logs", unloadedTable }: {
  orgStore?: "ready" | "pending" | "failed";
  scope?: DashboardScope["kind"];
  billingEnabled?: boolean;
  path?: string;
  /** A table left unseeded, whose read fails here: the test has no server runtime. */
  unloadedTable?: string;
} = {}) {
  // An unloaded table needs the browser's Query defaults, which retry, to read it.
  const client = new QueryClient(unloadedTable ? undefined : { defaultOptions: { queries: { enabled: false, retry: false, staleTime: Infinity } } });
  clients.push(client);
  client.setQueryData(organizationKeys.state("acme"), {
    activeOrganization: { id: "org", slug: "acme", name: "Acme" },
    organizations: [{ id: "org", slug: "acme", name: "Acme" }, { id: "other", slug: "other", name: "Other" }],
    billingEnabled,
  });
  for (const table of orgStoreTableNames.filter((name) => name !== unloadedTable)) client.setQueryData(["collections", "test-session", "test-user", "acme", table], orgStoreSeed([]));
  const storeScope = { queryClient: client, sessionId: "test-session", userId: "test-user" };
  const store = orgStoreOptions("acme", storeScope);
  let resolveOrgStore = (_ready: boolean) => {};
  if (orgStore === "ready") client.setQueryData(store.queryKey, true);
  else if (orgStore === "pending") void client.fetchQuery({ ...store, queryFn: () => new Promise<boolean>((resolve) => { resolveOrgStore = resolve; }) });
  // An unloaded table fails the gate's own read, leaving its collection in `error` as in the browser.
  else if (unloadedTable) await client.fetchQuery(store).catch(() => {});
  else await client.fetchQuery({ ...store, queryFn: () => Promise.reject(new Error("offline")) }).catch(() => {});
  RootRoute.updateLoader({ loader: () => ({ theme: "light", session: savedSession }) });
  Object.assign(RootRoute.options, { shellComponent: Fragment });
  const root = RootRoute.update({ component: () => <ThemeProvider theme="light"><Outlet /></ThemeProvider> });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", beforeLoad: () => ({ session: savedSession }) });
  const cloud = createRoute({ getParentRoute: () => protectedRoute, path: "cloud" });
  const organization = createRoute({ getParentRoute: () => cloud, path: "$organizationSlug", component: () => (
    <DashboardShell scope={scope === "all"
      ? { kind: "all", organizationSlug: "acme" }
      : { kind: "environment", organizationSlug: "acme", projectSlug: "store", environmentSlug: "production" }} chat={undefined} onChat={() => {}}><Outlet /></DashboardShell>
  ) });
  const projectLayout = createRoute({ getParentRoute: () => organization, id: "_project" });
  const project = createRoute({ getParentRoute: () => projectLayout, path: "$projectSlug" });
  const environment = createRoute({ getParentRoute: () => project, path: "$environmentSlug" });
  const logs = createRoute({ getParentRoute: () => environment, path: "logs", staticData: { section: "logs" }, component: () => <div>Log entries</div> });
  const settings = createRoute({ getParentRoute: () => environment, path: "settings", staticData: { section: "settings" }, component: () => <div>Environment preferences</div> });
  const deployments = createRoute({ getParentRoute: () => environment, path: "deployments", staticData: { section: "deployments" }, component: () => <div>Deployment runs</div> });
  const versions = createRoute({ getParentRoute: () => environment, path: "deployments/versions", staticData: { section: "deployments" }, component: () => <div>Deployment runs</div> });
  const canvasLayout = createRoute({ getParentRoute: () => environment, id: "_canvas", component: Outlet });
  const canvas = createRoute({ getParentRoute: () => canvasLayout, path: "/", component: () => <div>Canvas nodes</div> });
  const orgLayout = createRoute({ getParentRoute: () => organization, id: "_org" });
  const account = createRoute({ getParentRoute: () => orgLayout, path: "~/account", staticData: { section: "account" }, component: () => <div>Account sections</div> });
  const router = createRouter({
    context: { queryClient: client, dbClient: getDbClient(client) },
    routeTree: root.addChildren([protectedRoute.addChildren([cloud.addChildren([organization.addChildren([projectLayout.addChildren([project.addChildren([environment.addChildren([logs, settings, deployments, versions, canvasLayout.addChildren([canvas])])])]), orgLayout.addChildren([account])])])])]),
    history: createMemoryHistory({ initialEntries: [path] }),
    scrollRestoration: true, scrollToTopSelectors: [scrollSelector],
  });
  await router.load();
  const view = render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
  const rail = await screen.findByRole("navigation", { name: "Dashboard navigation" });
  await waitFor(() => expect(router.state.status).toBe("idle"));
  if (orgStore === "ready" && scope === "environment") {
    await waitFor(() => expect(screen.getAllByRole("button", { name: "Environment: production" }).length).toBeGreaterThan(0));
  }
  return { ...view, router, rail, resolveOrgStore };
}

async function openAccountMenu(rail: HTMLElement) {
  fireEvent.click(within(rail).getByRole("button", { name: "Open account menu" }));
  return screen.findByRole("menu");
}

it("keeps the shell usable while the Org Store loads, then reveals the page", async () => {
  const { resolveOrgStore } = await show({ orgStore: "pending" });
  expect(await screen.findByRole("status", { name: "Loading page" })).toBeTruthy();
  expect(screen.queryByText("Log entries")).toBeNull();
  await act(async () => { resolveOrgStore(true); });
  expect(await screen.findByText("Log entries")).toBeTruthy();
});

it("shows a retryable Org Store failure inside the shell and recovers", async () => {
  await show({ orgStore: "failed" });
  expect(await screen.findByText("Organization data couldn’t load")).toBeTruthy();
  expect(screen.getByRole("navigation", { name: "Dashboard navigation" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("Log entries")).toBeTruthy();
  expect(screen.queryByText("Organization data couldn’t load")).toBeNull();
});

it("returns to the Org Store failure after a Retry while a table still can't load", async () => {
  const table = ["collections", "test-session", "test-user", "acme", "organization_server_upgrades"];
  const { router } = await show({ orgStore: "failed", unloadedTable: "organization_server_upgrades" });
  expect(await screen.findByText("Organization data couldn’t load")).toBeTruthy();
  const client = router.options.context.queryClient;
  expect(client.getQueryState(table)?.status).toBe("error");
  let reads = 0;
  const stop = client.getQueryCache().subscribe((event) => {
    if (event.type === "updated" && event.action.type === "fetch" && event.query.queryHash === hashKey(table)) reads += 1;
  });
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  // The gate answers after one read, not after Query's 1 s, 2 s and 4 s backoff.
  expect(await screen.findByText("Organization data couldn’t load", {}, { timeout: 3000 })).toBeTruthy();
  stop();
  expect(reads).toBe(1);
  expect(screen.queryByText("Log entries")).toBeNull();
  expect(screen.queryByText(/Could not refresh organization data/)).toBeNull();
});

it("puts the logo, the five places, the way back to the organization and the account in the rail, with the current place marked", async () => {
  const { rail } = await show();
  const links = within(rail).getAllByRole("link");
  expect(links.map((link) => link.getAttribute("aria-label") ?? link.textContent)).toEqual(
    ["Projects", "Architecture", "Deployments", "Logs", "Analytics", "Settings", "Projects", "Servers", "Activity", "Organization"],
  );
  expect(links[0]?.getAttribute("href")).toBe("/cloud/acme/~");
  expect(links[0]?.getAttribute("title")).toBe("Projects");
  expect(links.filter((link) => link.getAttribute("aria-current") === "page").map((link) => link.textContent)).toEqual(["Logs"]);
  const account = within(rail).getByRole("button", { name: "Open account menu" });
  expect(within(account).getByText("Test User")).toBeTruthy();
  expect(within(account).getByText("Acme")).toBeTruthy();
  const banner = screen.getByRole("banner");
  expect(within(banner).getByText("Logs")).toBeTruthy();
  expect(screen.queryByRole("heading")).toBeNull();
});

it("narrows the rail to named icons wherever the canvas shows", async () => {
  const { rail, router } = await show({ path: "/cloud/acme/store/production" });
  expect(await screen.findByText("Canvas nodes")).toBeTruthy();
  const architecture = within(rail).getByRole("link", { name: "Architecture" });
  expect(architecture.getAttribute("aria-current")).toBe("page");
  expect(within(architecture).getByText("Architecture").className).toContain("sr-only");
  const account = within(rail).getByRole("button", { name: "Open account menu" });
  expect(account.getAttribute("title")).toBe("Test User");
  expect(within(account).queryByText("Acme")).toBeNull();
  await act(async () => { router.history.push("/cloud/acme/store/production/logs"); });
  await screen.findByText("Log entries");
  expect(within(within(rail).getByRole("link", { name: "Logs" })).getByText("Logs").className).not.toContain("sr-only");
});

it("keeps four tabs on phones, with the rest and the organization under More, which names the open one", async () => {
  const { router } = await show();
  const tabs = screen.getByRole("navigation", { name: "Places" });
  expect(within(tabs).getAllByRole("link").map((link) => link.textContent)).toEqual(["Architecture", "Deployments", "Logs"]);
  fireEvent.click(within(tabs).getByRole("button", { name: "More" }));
  const sheet = await screen.findByRole("dialog", { name: "More places" });
  expect(within(sheet).getAllByRole("link").map((link) => link.textContent)).toEqual(["Analytics", "Settings", "Projects", "Servers", "Activity", "Organization"]);
  fireEvent.click(within(sheet).getByRole("link", { name: "Settings" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/store/production/settings"));
  await waitFor(() => expect(within(tabs).getByRole("button", { name: "Settings" }).getAttribute("aria-current")).toBe("page"));
  expect(within(tabs).getByRole("link", { name: "Logs" }).getAttribute("aria-current")).toBeNull();
});

it("lists Deployments' sections under it in the rail, and on phones under the top bar", async () => {
  const { rail, router } = await show({ path: "/cloud/acme/store/production/deployments" });
  await screen.findByText("Deployment runs");
  expect(within(rail).queryByRole("link", { name: "Deployments" })).toBeNull();
  const strip = screen.getByRole("navigation", { name: "Deployments sections" });
  for (const nav of [rail, strip]) {
    expect(within(nav).getByRole("link", { name: "Runs" }).getAttribute("aria-current")).toBe("page");
    expect(within(nav).getByRole("link", { name: "Versions" }).getAttribute("aria-current")).toBeNull();
  }
  fireEvent.click(within(rail).getByRole("link", { name: "Versions" }));
  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/store/production/deployments/versions"));
  await waitFor(() => expect(within(strip).getByRole("link", { name: "Versions" }).getAttribute("aria-current")).toBe("page"));
  expect(within(rail).getByRole("link", { name: "Runs" }).getAttribute("aria-current")).toBeNull();
});

it("gives Settings no sections", async () => {
  const { rail } = await show({ path: "/cloud/acme/store/production/settings" });
  await screen.findByText("Environment preferences");
  expect(within(rail).getByRole("link", { name: "Settings" }).getAttribute("aria-current")).toBe("page");
  expect(screen.queryByRole("navigation", { name: "Settings sections" })).toBeNull();
});

/** A phone strip 100px wide holding 300px of sections, the last one starting at 250px. */
function stubPhoneStrip() {
  const scroller = (el: Element) => el.parentElement?.tagName === "NAV" && el.parentElement.getAttribute("aria-label")?.endsWith("sections");
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) { return scroller(this) ? 100 : 0; });
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) { return scroller(this) ? 300 : 0; });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const offset = scroller(this) ? 0 : this.textContent === "Versions" ? 250 - (this.parentElement?.scrollLeft ?? 0) : 0 - (this.parentElement?.scrollLeft ?? 0);
    const width = scroller(this) ? 100 : 50;
    return { left: offset, right: offset + width, width, top: 0, bottom: 0, height: 0, x: offset, y: 0, toJSON() {} };
  });
}

it("signals on a phone that the sections run past the strip's end", async () => {
  stubPhoneStrip();
  await show({ path: "/cloud/acme/store/production/deployments" });
  await screen.findByText("Deployment runs");
  const scroller = screen.getByRole("navigation", { name: "Deployments sections" }).firstElementChild;
  expect(scroller?.getAttribute("data-overflow")).toBe("end");
});

it("scrolls a phone's current section into view and signals the sections before it", async () => {
  stubPhoneStrip();
  await show({ path: "/cloud/acme/store/production/deployments/versions" });
  await screen.findByText("Deployment runs");
  const strip = screen.getByRole("navigation", { name: "Deployments sections" });
  const current = within(strip).getByRole("link", { name: "Versions" });
  expect(current.getAttribute("aria-current")).toBe("page");
  const { left, right } = current.getBoundingClientRect();
  expect(left).toBeGreaterThanOrEqual(0);
  expect(right).toBeLessThanOrEqual(100);
  expect(strip.firstElementChild?.getAttribute("data-overflow")).toBe("start");
});

it("reveals a phone's current section again after the strip resizes", async () => {
  stubPhoneStrip();
  const resized: (() => void)[] = [];
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resized.push(callback); }
    observe() {}
    disconnect() {}
  });
  await show({ path: "/cloud/acme/store/production/deployments/versions" });
  await screen.findByText("Deployment runs");
  const strip = screen.getByRole("navigation", { name: "Deployments sections" });
  const scroller = strip.firstElementChild as HTMLElement;
  // The browser clamps the scroll position to zero while the sections fit, as when a phone rotates to landscape and back.
  scroller.scrollLeft = 0;
  expect(within(strip).getByRole("link", { name: "Versions" }).getBoundingClientRect().right).toBeGreaterThan(100);
  await act(async () => { for (const callback of resized) callback(); });
  const { left, right } = within(strip).getByRole("link", { name: "Versions" }).getBoundingClientRect();
  expect(left).toBeGreaterThanOrEqual(0);
  expect(right).toBeLessThanOrEqual(100);
});

it("marks the avatar row as the current place on Account, with no rail entry of its own", async () => {
  const { rail } = await show({ scope: "all", path: "/cloud/acme/~/account" });
  await screen.findByText("Account sections");
  const trigger = within(rail).getByRole("button", { name: "Open account menu" });
  expect(trigger.getAttribute("aria-current")).toBe("page");
  expect(within(rail).queryByRole("link", { name: "Account" })).toBeNull();
  // The logo is labelled and Router marks it current under every organization page; place rows are named by their text.
  const places = within(rail).getAllByRole("link").filter((link) => !link.hasAttribute("aria-label"));
  expect(places.map((link) => link.textContent)).toEqual(["Projects", "Servers", "Activity", "Organization"]);
  expect(places.filter((link) => link.getAttribute("aria-current") === "page")).toEqual([]);
});

it("leaves the avatar row unmarked away from Account", async () => {
  const { rail } = await show();
  expect(within(rail).getByRole("button", { name: "Open account menu" }).getAttribute("aria-current")).toBeNull();
});

it("holds only Account, Security, organization switching, Theme, Home and Log out in the account menu, and applies a theme choice", async () => {
  const { rail } = await show();
  const menu = await openAccountMenu(rail);
  expect(within(menu).getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Account", "Security", "Switch organization", "Home", "Log out"]);
  expect(within(menu).getByRole("menuitem", { name: "Account" }).getAttribute("href")).toBe("/cloud/acme/~/account");
  expect(within(menu).getByRole("menuitem", { name: "Home" }).getAttribute("href")).toBe("/home");
  expect(within(menu).getAllByRole("menuitemradio").map((item) => item.textContent)).toEqual(["System", "Light", "Dark"]);
  expect(screen.getAllByText("test@example.com").length).toBeGreaterThan(0);
  fireEvent.click(within(menu).getByRole("menuitemradio", { name: "Dark" }));
  expect(document.documentElement.classList.contains("dark")).toBe(true);
  expect(document.cookie).toContain("theme=dark");
  fireEvent.keyDown(menu, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
});

it("gives organization pages their four places in the rail and the phone tab bar", async () => {
  const { rail } = await show({ scope: "all" });
  expect(within(rail).getAllByRole("link").map((link) => link.getAttribute("aria-label") ?? link.textContent))
    .toEqual(["Projects", "Projects", "Servers", "Activity", "Organization"]);
  expect(within(rail).queryByRole("separator")).toBeNull();
  const tabs = screen.getByRole("navigation", { name: "Places" });
  expect(within(tabs).getAllByRole("link").map((link) => link.textContent)).toEqual(["Projects", "Servers", "Activity", "Organization"]);
});

it("resets its persistent scroll surface when navigating to a different environment page", async () => {
  const { container, router } = await show();
  const surface = container.querySelector<HTMLElement>(scrollSelector);
  expect(surface).not.toBeNull();
  if (!surface) throw new Error("Dashboard scroll surface not found");
  surface.scrollTop = 640; fireEvent.scroll(surface);
  await act(async () => { router.history.push("/cloud/acme/store/production/settings"); });
  await screen.findByText("Environment preferences");
  expect(container.querySelector(scrollSelector)).toBe(surface);
  await waitFor(() => expect(surface.scrollTop).toBe(0));
});

it("keeps the agent closed, with its button in the top bar outside the page", async () => {
  await show({ path: "/cloud/acme/store/production" });
  expect(await screen.findByText("Canvas nodes")).toBeTruthy();
  const button = screen.getByRole("button", { name: "Agent" });
  expect(screen.getByRole("banner").contains(button)).toBe(true);
  expect(screen.getByRole("main").contains(button)).toBe(false);
  expect(button.getAttribute("aria-pressed")).toBe("false");
  expect(screen.queryByRole("region", { name: "Ployz agent" })).toBeNull();
});

it("names no place in the top bar on an organization page no place claims, such as a mistyped URL", async () => {
  await show({ scope: "all", path: "/cloud/acme/servers" });
  expect(screen.queryByRole("heading", { name: "Architecture" })).toBeNull();
});
