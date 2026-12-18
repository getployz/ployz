// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import type { InboxNotificationItem, NotificationSettings } from "#/modules/notifications/notification-types";
import { highestSeverity } from "#/modules/notifications/notification-types";
import * as notificationFns from "#/modules/notifications/notifications.functions";
import { inboxNotificationsOptions, notificationSettingsQueryOptions } from "#/modules/notifications/notifications.queries";
import { pendingProposalsOptions, proposalOptions, type ProposalView } from "#/modules/proposals/proposals.queries";
import { InboxButton } from "./inbox-button";

const unanswered = () => new Promise<never>(() => {});
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(unanswered));
  vi.spyOn(notificationFns, "markNotificationReadServerFn").mockImplementation(unanswered);
  vi.spyOn(notificationFns, "markAllNotificationsReadServerFn").mockImplementation(unanswered);
  vi.spyOn(notificationFns, "manualResolveNotificationServerFn").mockImplementation(unanswered);
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

const proposal: ProposalView = {
  id: "p1", status: "presented", project: "shop", environment: "production", environment_id: "e1",
  steps: [{ verb: "stop", service: "web", only: null, namespace: "shop-prod", runtime: "web" }],
  progress: [{ index: 1, verb: "stop", service: "web", state: "not_run", reason: null }], halt: null, reason: null,
  requested_by: "u1", withdrawn: false, asker: "Ada", connection: null, created_at: "2026-11-08T12:00:00.000Z", decided_at: null,
};

const join = (name: string, rest: Pick<PendingJoin, "expected" | "credentialId" | "cliApproving">) =>
  asTestDouble<PendingJoin>()({ join: { machine: { id: name, name } }, code: `code-${name}`, ...rest });

const note = (id: string, rest: Partial<InboxNotificationItem> = {}): InboxNotificationItem => ({
  id, organizationId: "o1", organizationSlug: "acme", organizationName: "Acme", kind: "uptime", severity: "warning",
  status: "active", title: `Alert ${id}`, body: "Something happened.", target: null, count: 1, isRead: false,
  resolvedAt: null, resolvedByName: null, createdAt: "2026-12-07T10:00:00.000Z", updatedAt: "2026-12-07T10:00:00.000Z", ...rest,
});

const feedOf = (active: InboxNotificationItem[], resolved: InboxNotificationItem[] = []) => ({
  active, resolved, unreadActiveCount: active.filter((item) => !item.isRead).length, highestUnreadSeverity: highestSeverity(active),
});

type Feed = ReturnType<typeof feedOf>;

const settings: NotificationSettings = {
  mailOn: true, shippingOn: true,
  channels: {
    uptime: "email",
    "deploy-failed": "email",
    "upgrade-failed": "email",
    crash: "email",
    "server-offline": "email",
    "domain-attention": "email",
    "volume-space": "email",
    "server-disk-space": "email",
  },
  inApp: {
    uptime: true,
    "deploy-failed": true,
    "upgrade-failed": true,
    crash: true,
    "server-offline": true,
    "domain-attention": true,
    "volume-space": true,
    "server-disk-space": true,
  },
};

function show({ proposals = [], joins = [], liveUntil = new Date(Date.now() + 60_000), feed = feedOf([]), all, at = "/a" }: {
  proposals?: ProposalView[]; joins?: PendingJoin[]; liveUntil?: Date | null; feed?: Feed; all?: Feed; at?: string;
} = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  client.setQueryData(pendingProposalsOptions("acme").queryKey, proposals);
  for (const each of proposals) client.setQueryData(proposalOptions("acme", each.id).queryKey, each);
  client.setQueryData(claimsLiveQueryOptions("acme").queryKey, liveUntil);
  client.setQueryData(pendingJoinsQueryOptions("acme", liveUntil).queryKey, joins);
  client.setQueryData(inboxNotificationsOptions("organization", "acme").queryKey, feed);
  if (all) client.setQueryData(inboxNotificationsOptions("all").queryKey, all);
  client.setQueryData(notificationSettingsQueryOptions().queryKey, settings);
  const root = createRootRoute({ component: () => <InboxButton organizationSlug="acme" /> });
  const routeTree = root.addChildren(["/a", "/b"].map((path) => createRoute({ getParentRoute: () => root, path })));
  const router = createRouter({ routeTree, history: createMemoryHistory({ initialEntries: [at] }) });
  render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
  return router;
}

const openNotifications = async (name: string) => {
  fireEvent.click(await screen.findByRole("button", { name }));
  const sheet = screen.getByRole("dialog", { name: "Inbox" });
  fireEvent.click(within(sheet).getByRole("tab", { name: /Notifications/u }));
  return sheet;
};

it("counts the proposals and the joins this person can approve, and lists them under Needs you", async () => {
  show({ proposals: [proposal], joins: [
    join("s1", { expected: null, credentialId: null, cliApproving: true }),
    join("s2", { expected: { kind: "device", code: "dev1" }, credentialId: null, cliApproving: false }),
    join("s3", { expected: null, credentialId: null, cliApproving: false }),
    join("s4", { expected: { kind: "passkey", code: "pk1" }, credentialId: "cred", cliApproving: false }),
  ] });
  fireEvent.click(await screen.findByRole("button", { name: "Inbox, 3 waiting on you" }));
  const sheet = screen.getByRole("dialog", { name: "Inbox" });
  expect(await within(sheet).findByLabelText("1 step in shop/production need approval")).toBeTruthy();
  const joins = within(sheet).getByRole("region", { name: "Servers waiting to join" });
  expect(within(joins).getAllByRole("listitem").map((row) => row.querySelector(".font-medium")?.textContent)).toEqual(["s3", "s4"]);
});

it("shows no count when nothing waits", async () => {
  show({ joins: [join("s1", { expected: null, credentialId: null, cliApproving: true })] });
  const sheet = await openNotifications("Inbox");
  expect(within(sheet).getByText("No notifications")).toBeTruthy();
});

it("drops joins it last read once no claim lives", async () => {
  show({ joins: [join("s3", { expected: null, credentialId: null, cliApproving: false })], liveUntil: null });
  expect(await screen.findByRole("button", { name: "Inbox" })).toBeTruthy();
});

it("closes when a link inside leaves the page it opened on", async () => {
  const router = show({ proposals: [proposal] });
  fireEvent.click(await screen.findByRole("button", { name: "Inbox, 1 waiting on you" }));
  expect(screen.getByRole("dialog", { name: "Inbox" })).toBeTruthy();
  await act(async () => { router.history.push("/b"); await router.load(); });
  await act(async () => { router.history.push("/a"); await router.load(); });
  expect(screen.queryByRole("dialog", { name: "Inbox" })).toBeNull();
});

it("opens on Needs you from an agent's approval link, and stays shut once closed", async () => {
  const router = show({ proposals: [proposal], at: "/a?inbox=needs-you" });
  const sheet = await screen.findByRole("dialog", { name: "Inbox" });
  expect(await within(sheet).findByLabelText("1 step in shop/production need approval")).toBeTruthy();
  fireEvent.keyDown(sheet, { key: "Escape" });
  await vi.waitFor(() => expect(router.state.location.search).toEqual({}));
  await vi.waitFor(() => expect(screen.queryByRole("dialog", { name: "Inbox" })).toBeNull());
});

it("adds unread notifications to the count, red when one is a failure and amber otherwise", async () => {
  show({ proposals: [proposal], feed: feedOf([note("n1", { severity: "destructive" }), note("n2")]) });
  const trigger = await screen.findByRole("button", { name: "Inbox, 1 waiting on you, 2 unread notifications" });
  expect(within(trigger).getByText("3").className).toContain("text-destructive");
  cleanup();

  show({ feed: feedOf([note("n1"), note("n2", { severity: "info" }), note("n3", { severity: "destructive", isRead: true })]) });
  const amber = await screen.findByRole("button", { name: "Inbox, 2 unread notifications" });
  expect(within(amber).getByText("2").className).toContain("text-warning");
});

it("splits Active from Resolved, and names who resolved one", async () => {
  show({ feed: feedOf([note("n1")], [note("n2", { status: "resolved", resolvedByName: "Ada" }), note("n3", { status: "resolved" })]) });
  const sheet = await openNotifications("Inbox, 1 unread notification");
  const active = within(sheet).getByRole("region", { name: "Active" });
  const resolved = within(sheet).getByRole("region", { name: "Resolved" });
  expect(within(active).getByText("Alert n1")).toBeTruthy();
  expect(within(active).getByRole("button", { name: "Resolve" })).toBeTruthy();
  const rows = within(resolved).getAllByRole("listitem");
  expect(rows.map((row) => row.textContent)).toEqual([expect.stringContaining("Resolved by Ada"), expect.stringMatching(/Resolved$/u)]);
  expect(within(resolved).queryByRole("button", { name: "Resolve" })).toBeNull();
});

it("shows every organization's notifications, each named, under All", async () => {
  show({
    feed: feedOf([note("n1")]),
    all: feedOf([note("n1"), note("n9", { organizationSlug: "globex", organizationName: "Globex" })]),
  });
  const sheet = await openNotifications("Inbox, 1 unread notification");
  expect(within(sheet).queryByText("Alert n9")).toBeNull();
  expect(within(sheet).queryByText("Globex")).toBeNull();
  fireEvent.click(within(sheet).getByRole("button", { name: "All" }));
  expect(await within(sheet).findByText("Alert n9")).toBeTruthy();
  expect(within(sheet).getByText("Globex")).toBeTruthy();
});

it("marks everything read and clears the count", async () => {
  show({ feed: feedOf([note("n1"), note("n2")]) });
  const sheet = await openNotifications("Inbox, 2 unread notifications");
  fireEvent.click(within(sheet).getByRole("button", { name: "Mark all read" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "Inbox", hidden: true })).toBeTruthy());
  expect((within(sheet).getByRole("button", { name: "Mark all read" }) as HTMLButtonElement).disabled).toBe(true);
});

it("resolves an active notification without opening it", async () => {
  const router = show({ feed: feedOf([note("n1", { target: { kind: "server", organizationSlug: "acme" } })]) });
  const sheet = await openNotifications("Inbox, 1 unread notification");
  fireEvent.click(within(sheet).getByRole("button", { name: "Resolve" }));
  const resolved = await within(sheet).findByRole("region", { name: "Resolved" });
  expect(within(resolved).getByText("Alert n1")).toBeTruthy();
  expect(within(sheet).queryByRole("region", { name: "Active" })).toBeNull();
  expect(router.state.location.pathname).toBe("/a");
});

it("opening a notification marks it read, goes to what it's about, and closes the Inbox", async () => {
  const router = show({ feed: feedOf([note("n1", { target: { kind: "server", organizationSlug: "acme", machineId: "m1" } })]) });
  const sheet = await openNotifications("Inbox, 1 unread notification");
  await act(async () => { fireEvent.click(within(sheet).getByText("Alert n1")); });
  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/~/servers/m1"));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Inbox" })).toBeNull());
  expect(screen.getByRole("button", { name: "Inbox", hidden: true })).toBeTruthy();
});

it("opens notification preferences inside the Inbox, and goes back", async () => {
  show();
  fireEvent.click(await screen.findByRole("button", { name: "Inbox" }));
  const sheet = screen.getByRole("dialog", { name: "Inbox" });
  fireEvent.click(within(sheet).getByRole("button", { name: "Notification preferences" }));
  expect(within(sheet).getByRole("switch", { name: "Uptime incidents: In-app" })).toBeTruthy();
  expect(within(sheet).queryByRole("tab", { name: /Needs you/u })).toBeNull();
  fireEvent.click(within(sheet).getByRole("button", { name: "Back" }));
  expect(within(sheet).getByRole("tab", { name: /Needs you/u })).toBeTruthy();
});
