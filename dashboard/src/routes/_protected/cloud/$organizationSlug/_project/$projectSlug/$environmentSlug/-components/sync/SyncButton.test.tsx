// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import {
  createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider,
} from "@tanstack/react-router";
import type {
  ConfigCommand, ConfigQuery, ConfigView, EnvironmentListing, RowId, SyncRow, SyncView, Synced,
} from "@ployz/sdk";
import { toast } from "sonner";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as scopes from "#/collections/use-collection-scope";
import * as functions from "#/modules/config-store/store.functions";
import * as sealingFunctions from "#/modules/sealing/sealing.functions";
import { environmentsQuery, storeViewPrefix, syncQuery } from "#/modules/config-store/store-view.queries";
import { SyncButton } from "./SyncButton";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Element.prototype.scrollIntoView ??= () => {};
  vi.spyOn(sealingFunctions, "readSealingFn").mockResolvedValue({ organizationId: "org", sealing: { state: "no_server" } });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.replaceChildren(); });

const fixApi = { project: "shop", environment: "fix-api" };
const summary = (name: string) => ({ id: `id-${name}`, project: "shop", name, revision: 1 });
const listing = (name: string, extra: Partial<EnvironmentListing> = {}): EnvironmentListing =>
  ({ id: `id-${name}`, name, default: false, copied_from: null, removal: null, merged: false, asks: { agent_deploys: "ask", destructive_deploys: "ask" }, ...extra });
const row = (name: string, extra: Partial<SyncRow> = {}): SyncRow => ({
  row: `a:${name}` as RowId, node: "api", kind: "service", name, change: "edited", text: `api ${name}`, from: null, into: null,
  ticked: true, requires: null, secret: false, fingerprint: `f-${name}`, ...extra,
});
const cache = row("node", { row: "c:node" as RowId, node: "cache", name: null, change: "new", text: "Service cache", fingerprint: "f-cache" });
const rows = [
  row("source", { text: "api source shop/api:1.8 → shop/api:1.9" }),
  row("env.LOG_LEVEL", { text: "api LOG_LEVEL warn → debug" }),
  row("env.STRIPE_WEBHOOK_SECRET", { text: "api STRIPE_WEBHOOK_SECRET: secret, value not shown", change: "new", secret: true, from: { secret: true } }),
  cache,
  row("env.MODE", { row: "c:variables.MODE" as RowId, node: "cache", text: "cache MODE lru", change: "new", requires: cache.row, fingerprint: "f-mode" }),
];
const production = { project: "shop", environment: "production" };
const syncView = (extra: Partial<SyncView> = {}): SyncView => ({ from: summary("production"), into: summary("fix-api"), rows, ...extra });
/** What a Sync answers: every row landed. */
const synced = (landed: SyncRow[], clashed: Synced["clashed"] = []) => ({ ok: true, value: {
  written: "synced", from: summary("production"), into: summary("fix-api"), landed, clashed, staged: [],
} });

function open({ at = "fix-api", sync = syncView(), environments = [
  listing("staging"), listing("production", { default: true }), listing("fix-api", { copied_from: "production" }), listing("demo"),
] }: { at?: string; sync?: SyncView; environments?: EnvironmentListing[] } = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
  vi.spyOn(scopes, "useCollectionScope").mockReturnValue({ queryClient, sessionId: "session", userId: "user" });
  vi.spyOn(toast, "error").mockImplementation(() => "toast");
  const success = vi.spyOn(toast, "success").mockImplementation(() => "toast");
  const seed = (query: ConfigQuery, value: ConfigView) =>
    queryClient.setQueryData([...storeViewPrefix("acme"), "session", "user", query], { ok: true, value });
  seed(environmentsQuery("shop"), { view: "environments", project: { id: "shop", name: "shop" }, environments });
  seed(syncQuery(production, "fix-api"), { view: "sync", ...sync });
  // The Sync view as the Store has it now: a test changes it to what a write leaves.
  const store = { sync };
  // What a refetch reads: that Sync view and the views as seeded.
  vi.spyOn(functions, "readStoreViewServerFn").mockImplementation(({ data }) => {
    const seeded = queryClient.getQueryData([...storeViewPrefix("acme"), "session", "user", data.query]);
    // SAFETY: the views these tests read are seeded ones and the Sync view.
    return Promise.resolve((data.query.query === "sync" ? { ok: true, value: { view: "sync", ...store.sync } }
      : seeded ?? { ok: false, refusal: { code: "not_found", message: "Not seeded", details: {} } }) as never);
  });
  const write = vi.spyOn(functions, "writeStoreServerFn").mockResolvedValue(synced(rows) as never);
  const commands = () => write.mock.calls.map(([call]): ConfigCommand | undefined => call?.data.command);

  const root = createRootRoute({ component: Outlet });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", component: Outlet });
  const organization = createRoute({ getParentRoute: () => protectedRoute, path: "cloud/$organizationSlug", component: Outlet });
  const projectGroup = createRoute({ getParentRoute: () => organization, id: "_project", component: Outlet });
  const environment = createRoute({
    getParentRoute: () => projectGroup, path: "$projectSlug/$environmentSlug",
    loader: ({ params }) => ({ store: { project: params.projectSlug, environment: params.environmentSlug } }),
    component: () => <><SyncButton /><Outlet /></>,
  });
  const canvas = createRoute({ getParentRoute: () => environment, path: "/", component: () => null });
  const router = createRouter({
    routeTree: root.addChildren([protectedRoute.addChildren([organization.addChildren([projectGroup.addChildren([environment.addChildren([canvas])])])])]),
    history: createMemoryHistory({ initialEntries: [`/cloud/acme/shop/${at}`] }),
  });
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  return { router, write, commands, success, store, queryClient };
}

async function dialog() {
  fireEvent.click(await screen.findByRole("button", { name: "Sync" }));
  return within(await screen.findByRole("dialog", { name: /^Sync from/u }));
}

it("opens Sync from the Environment it was copied from, with every row ticked", async () => {
  const app = open();
  const sync = await dialog();
  expect(within(sync.getByRole("combobox", { name: "Environment to sync from" })).getByText("production")).toBeTruthy();
  fireEvent.click(sync.getByRole("combobox", { name: "Environment to sync from" }));
  expect((await screen.findAllByRole("option")).map((option) => option.textContent)).toEqual(["production", "staging", "demo"]);
  expect(sync.getByText("These become fix-api's changes to deploy.")).toBeTruthy();
  expect(within(sync.getByRole("region", { name: "api" })).getAllByRole("listitem").map((item) => item.textContent)).toEqual([
    "api source shop/api:1.8 → shop/api:1.9",
    "api LOG_LEVEL warn → debug",
    "api STRIPE_WEBHOOK_SECRET: secret, value not shownNew",
  ]);
  // A secret arrives by name only: the row takes fix-api's own value.
  expect(sync.getByLabelText("fix-api's value of STRIPE_WEBHOOK_SECRET")).toBeTruthy();
  fireEvent.click(sync.getByRole("button", { name: "Sync 5 changes" }));
  await waitFor(() => expect(app.commands()).toEqual([{
    command: "sync", from: production, into: fixApi, values: {},
    rows: rows.map(({ row: id, fingerprint }) => ({ row: id, fingerprint })),
  }]));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(app.success.mock.calls.at(0)).toEqual(["Synced 5 changes from production"]);
  expect(app.router.state.location.pathname).toBe("/cloud/acme/shop/fix-api");
});

it("leaves a new node's rows out with it when it's unticked", async () => {
  const app = open();
  const sync = await dialog();
  fireEvent.click(sync.getByRole("checkbox", { name: /^Service cache/u }));
  expect(sync.getByRole("checkbox", { name: /^cache MODE lru/u }).getAttribute("aria-checked")).toBe("false");
  fireEvent.click(sync.getByRole("button", { name: "Sync 3 changes" }));
  await waitFor(() => expect(app.commands()[0]).toMatchObject({ rows: [
    { row: "a:source", fingerprint: "f-source" }, { row: "a:env.LOG_LEVEL", fingerprint: "f-env.LOG_LEVEL" },
    { row: "a:env.STRIPE_WEBHOOK_SECRET", fingerprint: "f-env.STRIPE_WEBHOOK_SECRET" },
  ] }));
});

it("keeps the dialog open on a clash, showing that row as it is now", async () => {
  const app = open();
  const now = row("env.LOG_LEVEL", { text: "api LOG_LEVEL info → debug", fingerprint: "f-fresh" });
  app.write.mockResolvedValueOnce(synced(rows.filter((one) => one.row !== now.row), [{ row: now.row, now }]) as never);
  // What the Store reads once the rest landed.
  app.store.sync = syncView({ rows: [now] });
  const sync = await dialog();
  fireEvent.click(sync.getByRole("button", { name: "Sync 5 changes" }));
  expect(await sync.findByText("Some changed since you looked and didn't sync.")).toBeTruthy();
  expect(app.success.mock.calls.at(0)).toEqual(["Synced 4 changes from production"]);
  await waitFor(() => expect(sync.getByText("api LOG_LEVEL info → debug")).toBeTruthy());
  expect(sync.getByText("Changed since you looked")).toBeTruthy();
  expect(sync.getByRole("button", { name: "Sync 1 change" })).toBeTruthy();
  expect(screen.getByRole("dialog")).toBeTruthy();
});

it("syncs into an Environment that wasn't copied from the first other one", async () => {
  const app = open({ at: "production" });
  app.store.sync = syncView({ from: summary("staging"), into: summary("production") });
  const sync = await dialog();
  expect(within(sync.getByRole("combobox", { name: "Environment to sync from" })).getByText("staging")).toBeTruthy();
  fireEvent.click(sync.getByRole("combobox", { name: "Environment to sync from" }));
  expect((await screen.findAllByRole("option")).map((option) => option.textContent)).toEqual(["staging", "fix-api", "demo"]);
  fireEvent.keyDown(await screen.findByRole("listbox"), { key: "Escape" });
  fireEvent.click(await sync.findByRole("button", { name: "Sync 5 changes" }));
  await waitFor(() => expect(app.commands()[0]).toMatchObject({ command: "sync", from: { project: "shop", environment: "staging" }, into: production }));
});

async function menu() {
  fireEvent.click(await screen.findByRole("button", { name: "More sync actions" }));
  return within(await screen.findByRole("menu"));
}

const pr = { pull_request: { repository_id: 1, number: 142 } };

it("shows a PR Environment Off, and its menu deploys it again", async () => {
  const removal = { kind: "deployment" as const, id: "d", number: 3, status: "applied" as const, saved: 0, services: [], ships: [], runner: null, upload: null, remove: true,
    admitted_by: null, admitted_at: 0, started_at: null, ended_at: null, message: null, push: null, ci: null, held: false, environment_id: "id-fix-api", in_flight: false, outcome: null };
  open({ environments: [listing("production", { default: true }), listing("fix-api", { ...pr, removal })] });
  expect(await screen.findByRole("button", { name: "Off" })).toBeTruthy();
  const items = await menu();
  expect(items.getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Deploy fix-api"]);
});

it("reads Shutting down while a closed pull request's removal waits, and can shut it down again", async () => {
  open({ environments: [listing("production", { default: true }),
    listing("fix-api", { ...pr, removal: { kind: "pending", because: "pull_request", since: 0 } })] });
  expect(await screen.findByRole("button", { name: "Shutting down" })).toBeTruthy();
  const items = await menu();
  expect(items.getByRole("menuitem", { name: "Shut down until the next push" }).getAttribute("aria-disabled")).toBeNull();
});

it("offers no shutdown on an Environment that isn't a PR Environment", async () => {
  open();
  expect(await screen.findByRole("button", { name: "Sync" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "More sync actions" })).toBeNull();
});
