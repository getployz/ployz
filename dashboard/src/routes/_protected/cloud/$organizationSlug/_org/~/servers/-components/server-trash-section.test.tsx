// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { Schema } from "effect";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rustMachineIdSchema } from "#/lib/schema";
import * as members from "#/modules/organization/members.queries";
import * as approval from "#/modules/trash/trash-approval";
import type { EnrichedTrashEntry } from "#/modules/trash/trash-owner";
import * as functions from "#/modules/trash/trash.functions";
import { ServerTrashSection } from "./server-trash-section";

const server = { id: Schema.decodeUnknownSync(rustMachineIdSchema)("1".repeat(32)), name: "web-1" };
const signed = "signed";
const first = "a".repeat(26);
const second = "b".repeat(26);
const third = "d".repeat(26);
const fourth = "e".repeat(26);

const entries: readonly EnrichedTrashEntry[] = [
  {
    entry: { id: first, place: "root", name: "shop-production_vol-pg", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 2_400_000_000 },
    server: { id: server.id, name: server.name, canRestoreInto: true },
    owner: { kind: "live_environment", project: "shop", environment: "production", volumeName: "pg-data", volumeExists: false },
  },
  {
    entry: { id: second, place: "root", name: "blog-production_vol-uploads", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 51_000_000 },
    server: { id: server.id, name: server.name, canRestoreInto: true },
    owner: { kind: "trashed_scope", project: "blog", environment: null, targetEnvironment: "production", volumeName: "uploads", volumeExists: true },
  },
  {
    entry: { id: fourth, place: "slot", name: "blog-production_vol-mirror", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 32_000_000 },
    server: { id: server.id, name: server.name, canRestoreInto: true },
    owner: { kind: "trashed_scope", project: "blog", environment: null, targetEnvironment: "production", volumeName: "blog-mirror", volumeExists: true },
  },
  {
    entry: { id: third, place: "root", name: "gone-prod_vol-legacy", trashed_at: 1_795_000_000, expires_at: 1_795_604_800, used_bytes: 120_000_000 },
    server: { id: server.id, name: server.name, canRestoreInto: false },
    owner: { kind: "deleted_project", namespace: "gone-prod" },
  },
];

const listed = {
  kind: "listed" as const,
  entries,
  unreadable: [{ id: "c".repeat(26), used_bytes: 1_000, reason: "its marks are missing" }],
  canRestoreInto: true,
};

beforeEach(() => {
  vi.spyOn(members, "useRoleGate").mockReturnValue({ allowed: true, reason: undefined });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderTrash(trash: Awaited<ReturnType<typeof functions.listServerTrashServerFn>>) {
  vi.spyOn(functions, "listServerTrashServerFn").mockResolvedValue(trash);
  const root = createRootRoute({
    component: () => <ServerTrashSection organizationSlug="ada" server={server} />,
  });
  const router = createRouter({ routeTree: root, history: createMemoryHistory({ initialEntries: ["/"] }) });
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
}

it("routes trashed-scope entries to Organization Trash and labels each entry by its place, with no Restore", async () => {
  renderTrash(listed);
  expect(await screen.findByText("pg-data")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Restore/ })).toBeNull();

  const pgRow = screen.getByText("pg-data").closest("[role=listitem]");
  if (!(pgRow instanceof HTMLElement)) throw new Error("Expected pg-data listitem");
  expect(pgRow.textContent).toContain("shop / production · 2.4 GB");
  expect(screen.getByText("pg-data").className).not.toContain("font-mono");

  const uploadsRow = screen.getByText("uploads").closest("[role=listitem]");
  if (!(uploadsRow instanceof HTMLElement)) throw new Error("Expected uploads listitem");
  expect(uploadsRow.textContent).toContain("Project blog is in Trash · 51 MB");
  expect(within(uploadsRow).getByText("Open Trash")).toBeTruthy();

  const mirrorRow = screen.getByText("blog-mirror").closest("[role=listitem]");
  if (!(mirrorRow instanceof HTMLElement)) throw new Error("Expected blog-mirror listitem");
  expect(mirrorRow.textContent).toContain("Project blog is in Trash · Mirror or old copy · 32 MB");

  const legacyRow = screen.getByText("gone-prod_vol-legacy").closest("[role=listitem]");
  if (!(legacyRow instanceof HTMLElement)) throw new Error("Expected legacy listitem");
  expect(screen.getByText("gone-prod_vol-legacy").className).toContain("font-mono");
  expect(legacyRow.textContent).toContain("Project deleted for good");

  expect(screen.getByText(/^Unreadable · /)).toBeTruthy();
  expect(screen.queryByRole("checkbox", { name: new RegExp("c".repeat(26)) })).toBeNull();
});

it("deletes the picked entries only once the server's name is typed, approving exactly those", async () => {
  const approve = vi.spyOn(approval, "approvedTrash").mockResolvedValue(signed);
  const emptyFn = vi.spyOn(functions, "emptyServerTrashServerFn").mockResolvedValue({ emptied: [first], missing: [], failed: [], restoring: [] });
  renderTrash(listed);
  fireEvent.click(await screen.findByRole("checkbox", { name: /pg-data/ }));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));

  const dialog = await screen.findByRole("alertdialog", { name: "Delete pg-data?" });
  expect(dialog.textContent).toContain("shop-production_vol-pg");
  expect(dialog.textContent).not.toContain("blog-production_vol-uploads");
  const confirm = within(dialog).getByRole("button", { name: "Delete" });
  expect(confirm.hasAttribute("disabled")).toBe(true);
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Type web-1 to confirm" }), { target: { value: "web-1" } });
  await waitFor(() => expect(confirm.hasAttribute("disabled")).toBe(false));
  fireEvent.click(confirm);

  await waitFor(() => expect(emptyFn).toHaveBeenCalled());
  expect(approve).toHaveBeenCalledWith(expect.anything(), "ada", server.id, "empty", [first]);
  expect(emptyFn).toHaveBeenCalledWith({ data: { organizationSlug: "ada", machineId: server.id, approval: "signed" } });
});

it("selects every entry but one being restored, and approves them all at once", async () => {
  const approve = vi.spyOn(approval, "approvedTrash").mockResolvedValue(signed);
  vi.spyOn(functions, "emptyServerTrashServerFn").mockResolvedValue({ emptied: [first, second, fourth], missing: [], failed: [], restoring: [] });
  renderTrash({
    ...listed,
    entries: entries.map((item) => (item.entry.id === third ? { ...item, entry: { ...item.entry, restoring: true } } : item)),
  });
  fireEvent.click(await screen.findByRole("button", { name: "Select all" }));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  const dialog = await screen.findByRole("alertdialog", { name: "Delete 3 entries?" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Type web-1 to confirm" }), { target: { value: "web-1" } });
  const confirm = within(dialog).getByRole("button", { name: "Delete" });
  await waitFor(() => expect(confirm.hasAttribute("disabled")).toBe(false));
  fireEvent.click(confirm);

  await waitFor(() => expect(approve).toHaveBeenCalledTimes(1));
  expect(approve).toHaveBeenCalledWith(expect.anything(), "ada", server.id, "empty", [first, second, fourth]);
});

it("gives no date for an entry that waits for a person", async () => {
  renderTrash({ ...listed, entries: entries.map((item) => (item.entry.id === first ? { ...item, entry: { ...item.entry, waits: true } } : item)) });
  const row = (await screen.findByText("pg-data")).closest("[role=listitem]");
  expect(row?.textContent).toContain("Kept until you delete it");
  expect(screen.getByText("uploads").closest("[role=listitem]")?.textContent).not.toContain("until you delete it");
});

it("says why a server's trash couldn't be read", async () => {
  renderTrash({ kind: "unread", message: "web-1 runs an older Ployz that shows its Trash only on the Server. Upgrade it to see its Trash here." });
  expect(await screen.findByText(/Upgrade it to see its Trash here/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Delete" })).toBeNull();
});
