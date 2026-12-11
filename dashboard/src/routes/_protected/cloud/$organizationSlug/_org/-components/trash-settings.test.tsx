// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, render, screen, within } from "@testing-library/react";
import { Schema } from "effect";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rustMachineIdSchema } from "#/lib/schema";
import * as collectionScope from "#/collections/use-collection-scope";
import * as storeViews from "#/modules/config-store/store-view.queries";
import * as members from "#/modules/organization/members.queries";
import * as functions from "#/modules/trash/trash.functions";
import { TrashSettings } from "./trash-settings";

const machineA = Schema.decodeUnknownSync(rustMachineIdSchema)("1".repeat(32));
const machineB = Schema.decodeUnknownSync(rustMachineIdSchema)("2".repeat(32));

const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });

beforeEach(() => {
  queryClient.clear();
  vi.spyOn(collectionScope, "useCollectionScope").mockReturnValue({ queryClient, sessionId: "session-1", userId: "user-1" });
  vi.spyOn(members, "useRoleGate").mockReturnValue({ allowed: true, reason: undefined });
  vi.spyOn(storeViews, "useStoreView").mockReturnValue({
    ok: true,
    value: {
      view: "trash",
      entries: [
        { project: "blog", environment: null, deleted_at: 1_795_000_000, deletes_at: 1_795_604_800, removing: false },
      ],
    },
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("enriches trashed projects with matching server volumes and lists standalone deleted volumes separately", async () => {
  vi.spyOn(functions, "listOrganizationTrashServerFn").mockResolvedValue({
    entries: [
      {
        entry: { id: "a".repeat(26), place: "root", name: "blog-prod_vol-db", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 2_400_000_000 },
        server: { id: machineA, name: "web-1", canRestoreInto: true },
        owner: { kind: "trashed_scope", project: "blog", environment: null, targetEnvironment: "production", volumeName: "blog-db", volumeExists: true },
      },
      {
        entry: { id: "d".repeat(26), place: "slot", name: "blog-prod_vol-db", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 2_400_000_000 },
        server: { id: machineB, name: "web-2", canRestoreInto: true },
        owner: { kind: "trashed_scope", project: "blog", environment: null, targetEnvironment: "production", volumeName: "blog-db", volumeExists: true },
      },
      {
        entry: { id: "b".repeat(26), place: "root", name: "shop-prod_vol-pg", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 1_200_000_000 },
        server: { id: machineA, name: "web-1", canRestoreInto: true },
        owner: { kind: "live_environment", project: "shop", environment: "production", volumeName: "pg-data", volumeExists: false },
      },
      {
        entry: { id: "c".repeat(26), place: "root", name: "gone-prod_vol-x1", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 500_000_000 },
        server: { id: machineB, name: "web-2", canRestoreInto: false },
        owner: { kind: "deleted_project", namespace: "gone-prod" },
      },
    ],
    unreadableServers: [{ id: "3".repeat(32), name: "web-3", message: "Offline." }],
  });

  const root = createRootRoute({
    component: () => <TrashSettings organizationSlug="ada" />,
  });
  const router = createRouter({ routeTree: root, history: createMemoryHistory({ initialEntries: ["/"] }) });

  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );

  expect(await screen.findByText("pg-data")).toBeTruthy();

  const blogRow = screen.getByText("blog").closest("[role=listitem]");
  expect(blogRow?.textContent).toContain("1 volume on web-1 (2.4 GB) comes back on deploy");

  const deletedVolumes = screen.getByRole("list", { name: "Deleted volumes" });
  const mirrorRow = within(deletedVolumes).getByText("blog-db").closest("[role=listitem]");
  expect(mirrorRow?.textContent).toContain("blog / production (in Trash) · Mirror or old copy · web-2");
  expect(within(deletedVolumes).getByText("pg-data")).toBeTruthy();

  const goneRow = within(deletedVolumes).getByText("gone-prod_vol-x1").closest("[role=listitem]");
  if (!(goneRow instanceof HTMLElement)) throw new Error("Expected gone-prod_vol-x1 listitem");
  expect(goneRow.textContent).toContain("Project deleted for good · web-2");
  const disabledRestore = within(goneRow).getByRole("button", { name: "Restore…" });
  expect(disabledRestore.hasAttribute("disabled")).toBe(true);
  expect(disabledRestore.getAttribute("title")).toContain("Upgrade web-2");

  expect(screen.getByText("Some servers couldn't load")).toBeTruthy();
  expect(screen.getByText("web-3: Offline.")).toBeTruthy();
});
