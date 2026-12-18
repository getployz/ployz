// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { Schema } from "effect";
import type { ConfigQuery, ConfigView, ConfigWritten, MachineId, ServiceListing, VolumeListing } from "@ployz/sdk";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as scopes from "#/collections/use-collection-scope";
import { asTestDouble } from "#/lib/test-double";
import * as mounts from "./StoreMounts";
import * as functions from "#/modules/config-store/store.functions";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { canvasQuery, storeViewOptions } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { StoreRenameLock } from "../../../../-components/StoreRenameLock";
import { InspectorPresentation } from "../../../../-components/CanvasInspectorHeader";
import * as changes from "../../../../-components/canvas/useStoreChangeActions";
import { StoreVolumeDrawer } from "./StoreVolumeDrawer";
import { volumeSearchSchema } from "./volume-pages";
import * as backupsFns from "#/modules/backups/backups.functions";
import * as volumesFns from "#/modules/volumes/volumes.functions";
import * as members from "#/modules/organization/members.queries";

const environment = { project: "shop", environment: "production" };
const env = { id: "env", ...environment, name: "production", revision: 1 };

beforeEach(() => { vi.spyOn(members, "useMemberGate").mockReturnValue({ allowed: true, reason: undefined }); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

async function openDrawer(url: string, volume: Partial<VolumeListing>, { realMounts = false, opens = true }: { realMounts?: boolean; opens?: boolean } = {}) {
  vi.stubGlobal("scrollTo", () => {});
  vi.spyOn(changes, "useStoreChangeActions").mockReturnValue(asTestDouble<ReturnType<typeof changes.useStoreChangeActions>>()({ dialog: null }));
  if (!realMounts) vi.spyOn(mounts, "StoreVolumeMounts").mockImplementation(() => <></>);
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const scope = { queryClient, sessionId: "s", userId: "u" };
  vi.spyOn(scopes, "useCollectionScope").mockReturnValue(scope);
  const listing: VolumeListing = {
    id: "vol", name: "data", mounts: [], deployed: false, storage_locked: false, change: null,
    storage: { kind: "docker" }, shared_writes: false, ...volume,
  };
  const services = [...new Set(listing.mounts.map((mount) => mount.service))]
    .map((name) => asTestDouble<ServiceListing>()({ id: name, name, private_dns: name, change: null }));
  function read(query: ConfigQuery): ConfigView {
    switch (query.query) {
      case "canvas": return {
        view: "canvas",
        environment: env,
        saved: 0,
        settings: { environment: env, settings: [] },
        services: { environment: env, services },
        diff: { environment: env, version: "1", saved: 0, holds_staged: false, total_count: 0, changes: [] },
        volumes: { environment: env, volumes: [listing], ever_born: [] },
        configs: { environment: env, configs: [] },
        namespace: { environment: env, namespace: "shop-prod", services: {} },
        rule: { environment: env, namespace: "shop-prod", rules: [], sources: [], images: [], target: [], changed: [], held: [], volumes: {} },
        service_defaults: [],
      };
      default: throw new Error(`Unexpected test query ${query.query}`);
    }
  }
  vi.spyOn(functions, "readStoreViewServerFn").mockImplementation(async ({ data }) => ({ ok: true, value: read(data.query) }));
  queryClient.setQueryData<unknown>(storeViewOptions("acme", scope, canvasQuery(environment)).queryKey, { ok: true, value: read(canvasQuery(environment)) });
  const root = createRootRoute({ component: Outlet });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", component: Outlet });
  const organization = createRoute({ getParentRoute: () => protectedRoute, path: "cloud/$organizationSlug", component: Outlet });
  const project = createRoute({ getParentRoute: () => organization, id: "_project", component: Outlet });
  const environmentRoute = createRoute({ getParentRoute: () => project, path: "$projectSlug/$environmentSlug", loader: () => ({ store: environment }), component: Outlet });
  const canvas = createRoute({ getParentRoute: () => environmentRoute, id: "_canvas", component: () => <StoreRenameLock><Outlet /></StoreRenameLock> });
  const resource = createRoute({
    getParentRoute: () => canvas, path: "resources/$resourceId", validateSearch: Schema.toStandardSchemaV1(volumeSearchSchema),
    component: () => (
      <InspectorPresentation value={{ takeover: false, toggleFullscreen() {} }}>
        <StoreVolumeDrawer params={{ organizationSlug: "acme", projectSlug: "shop", environmentSlug: "production", resourceId: "vol" }} />
      </InspectorPresentation>
    ),
  });
  const router = createRouter({ routeTree: root.addChildren([protectedRoute.addChildren([organization.addChildren([
    project.addChildren([environmentRoute.addChildren([canvas.addChildren([resource])])]),
  ])])]), history: createMemoryHistory({ initialEntries: [url] }) });
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  if (opens) await screen.findByRole("tab", { name: "Mirrors" });
  return queryClient;
}

it("locks the drawer and shows the new name while its rename is pending, so no edit names the volume by its old name", async () => {
  await openDrawer("/cloud/acme/shop/production/resources/vol?tab=settings", {});
  let answer!: (result: StoreResult<ConfigWritten>) => void;
  const write = vi.spyOn(functions, "writeStoreServerFn").mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
  fireEvent.click(screen.getByTitle("Edit volume name"));
  fireEvent.change(screen.getByRole("textbox", { name: "Edit volume name" }), { target: { value: "store" } });
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  await waitFor(() => expect(screen.getByRole("tab", { name: "Settings", hidden: true }).closest("[inert]")).not.toBeNull());
  expect(screen.getByTitle("Edit volume name").closest("[inert]")).not.toBeNull();
  expect(screen.getByTitle("Edit volume name").textContent).toBe("store");
  await act(async () => { answer({ ok: true, value: { written: "batch", results: [] } }); });
  await waitFor(() => expect(screen.getByRole("tab", { name: "Settings" }).closest("[inert]")).toBeNull());
  expect(screen.getByTitle("Edit volume name").closest("[inert]")).toBeNull();
});

it("locks a Volume's mounts while a Service they name is renaming, so Unmount never names it by its old name", async () => {
  const queryClient = await openDrawer("/cloud/acme/shop/production/resources/vol?tab=settings",
    { mounts: [asTestDouble<VolumeListing["mounts"][number]>()({ service: "web", path: "/data", change: null })] }, { realMounts: true });
  let answer!: (result: StoreResult<ConfigWritten>) => void;
  vi.spyOn(functions, "writeStoreServerFn").mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  const writer = renderHook(() => useStoreWriter("acme"), { wrapper }).result.current;
  const renamed = writer.commit({ command: "rename_service", environment, service: "web", name: "site" });
  const actions = () => screen.getByRole("button", { name: "Actions for web mount", hidden: true });
  await waitFor(() => expect(actions().closest("[inert]")).not.toBeNull());
  await act(async () => { answer({ ok: true, value: { written: "batch", results: [] } }); await renamed; });
  await waitFor(() => expect(actions().closest("[inert]")).toBeNull());
});

it.each([
  ["the Docker volume switch", "switch", "Use a plain Docker volume (not recommended)", "false", {}],
  ["the shared writes switch", "switch", "Allow shared writes", "true", {}],
] as const)("holds %s at the submitted value while its write runs", async (_, role, name, submitted, volume) => {
  await openDrawer("/cloud/acme/shop/production/resources/vol?tab=settings", volume);
  let answer!: (result: StoreResult<ConfigWritten>) => void;
  const write = vi.spyOn(functions, "writeStoreServerFn").mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
  const control = () => screen.getByRole(role, { name });
  fireEvent.click(control());
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(control().getAttribute("aria-checked")).toBe(submitted);
  await act(async () => { answer({ ok: true, value: { written: "batch", results: [] } }); });
  await waitFor(() => expect(control().getAttribute("aria-checked")).not.toBe(submitted));
});

const GB = 1_000_000_000;
const deployed = (maximumBytes = 10 * GB): Partial<VolumeListing> =>
  ({ deployed: true, storage_locked: true, storage: { kind: "provisioned", maximumBytes }, recorded_storage: 10 * GB });
const SETTINGS = "/cloud/acme/shop/production/resources/vol?tab=settings";
const limit = () => screen.getByRole("textbox", { name: "Storage limit" });
const enter = (value: string) => {
  fireEvent.change(limit(), { target: { value } });
  fireEvent.keyDown(limit(), { key: "Enter" });
};

it("grows a deployed volume once, holding the field until the Server answers", async () => {
  await openDrawer(SETTINGS, deployed());
  expect((limit() as HTMLInputElement).value).toBe("10");
  let answer!: (held: { bound_bytes: number }) => void;
  const resize = vi.spyOn(volumesFns, "resizeVolumeServerFn").mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
  enter("20");
  await waitFor(() => expect(resize).toHaveBeenCalledTimes(1));
  expect(resize.mock.calls[0]?.[0]?.data).toMatchObject({ organizationSlug: "acme", volumeId: "vol", environment, maximumBytes: 20 * GB });
  await screen.findByText("Growing to 20 GB…");
  expect(limit().hasAttribute("disabled")).toBe(true);
  await act(async () => { answer({ bound_bytes: 20 * GB }); });
  await waitFor(() => expect(limit().hasAttribute("disabled")).toBe(false));
});

it("refuses a smaller size in the field, before any resize is asked", async () => {
  await openDrawer(SETTINGS, deployed());
  const resize = vi.spyOn(volumesFns, "resizeVolumeServerFn");
  enter("5");
  await screen.findByText("data is deployed at 10 GB; this panel can't shrink it. Use ployz volume set data --size 5.");
  expect(resize).not.toHaveBeenCalled();
});

it("shows a resize the Server refuses in the field", async () => {
  await openDrawer(SETTINGS, deployed());
  vi.spyOn(volumesFns, "resizeVolumeServerFn").mockRejectedValue(new Error("fsn-1 has no room to grow data to 20 GB"));
  enter("20");
  await screen.findByText("fsn-1 has no room to grow data to 20 GB");
  expect(limit().hasAttribute("disabled")).toBe(false);
});

it("stages the held size back over a restored smaller revision, with no resize", async () => {
  await openDrawer(SETTINGS, deployed(4 * GB));
  screen.getByText("A restored revision asks for 4 GB; the servers keep 10 GB. Enter 10 to keep it.");
  expect((limit() as HTMLInputElement).value).toBe("4");
  const write = vi.spyOn(functions, "writeStoreServerFn").mockResolvedValue({ ok: true, value: { written: "batch", results: [] } });
  const resize = vi.spyOn(volumesFns, "resizeVolumeServerFn");
  enter("10");
  await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
  expect(JSON.stringify(write.mock.calls[0]?.[0])).toContain('"maximumBytes":10000000000');
  expect(resize).not.toHaveBeenCalled();
});

it("keeps a managed volume fixed when its first deploy left no copy", async () => {
  await openDrawer(SETTINGS, { ...deployed(), deployed: false });
  screen.getByText("Fixed after the first deploy.");
  expect(screen.queryByRole("textbox", { name: "Storage limit" })).toBeNull();
});

it("keeps a deployed Docker volume fixed", async () => {
  await openDrawer(SETTINGS, { deployed: true, storage_locked: true, storage: { kind: "docker" } });
  screen.getByText("Fixed after the first deploy.");
  expect(screen.queryByRole("textbox", { name: "Storage limit" })).toBeNull();
});

it("does not fire snapshots or backups RPCs on the Mirrors tab", async () => {
  const readSnapshots = vi.spyOn(volumesFns, "readSnapshotsServerFn").mockResolvedValue({ kind: "read", snapshots: [] });
  const readBackups = vi.spyOn(backupsFns, "readVolumeBackupsServerFn").mockResolvedValue({ state: "no_bucket" });
  const readPlaces = vi.spyOn(volumesFns, "readEnvironmentPlacesServerFn").mockResolvedValue({
    kind: "read",
    namespace: "shop-prod",
    places: { vol: asTestDouble<import("@ployz/sdk").Places>()({
      machine: "1".repeat(32) as MachineId, server: "fsn-1", in_use: null, mirrors: [], warning: null, usage: null,
      handed_to: null, silent: [], not_in_use: [],
    }) },
  });
  await openDrawer("/cloud/acme/shop/production/resources/vol", deployed());
  await waitFor(() => expect(readPlaces).toHaveBeenCalledTimes(1));
  expect(readSnapshots).not.toHaveBeenCalled();
  expect(readBackups).not.toHaveBeenCalled();
});
