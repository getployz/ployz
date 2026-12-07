// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { pendingProposalsOptions, proposalOptions, type ProposalView } from "#/modules/proposals/proposals.queries";
import { InboxButton } from "./inbox-button";

beforeEach(() => { vi.stubGlobal("fetch", vi.fn(() => new Promise(() => {}))); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const proposal: ProposalView = {
  id: "p1", status: "presented", project: "shop", environment: "production", environment_id: "e1",
  steps: [{ verb: "stop", service: "web", only: null, namespace: "shop-prod", runtime: "web" }],
  progress: [{ index: 1, verb: "stop", service: "web", state: "not_run", reason: null }], halt: null, reason: null,
  requested_by: "u1", withdrawn: false, asker: "Ada", connection: null, created_at: "2026-11-08T12:00:00.000Z", decided_at: null,
};

const join = (name: string, rest: Pick<PendingJoin, "expected" | "credentialId" | "cliApproving">) =>
  asTestDouble<PendingJoin>()({ join: { machine: { id: name, name } }, code: `code-${name}`, ...rest });

function show(proposals: ProposalView[], joins: PendingJoin[], liveUntil: Date | null = new Date(Date.now() + 60_000), at = "/a") {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  client.setQueryData(pendingProposalsOptions("acme").queryKey, proposals);
  for (const each of proposals) client.setQueryData(proposalOptions("acme", each.id).queryKey, each);
  client.setQueryData(claimsLiveQueryOptions("acme").queryKey, liveUntil);
  client.setQueryData(pendingJoinsQueryOptions("acme", liveUntil).queryKey, joins);
  const root = createRootRoute({ component: () => <InboxButton organizationSlug="acme" /> });
  const routeTree = root.addChildren(["/a", "/b"].map((path) => createRoute({ getParentRoute: () => root, path })));
  const router = createRouter({ routeTree, history: createMemoryHistory({ initialEntries: [at] }) });
  render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
  return router;
}

it("counts the proposals and the joins this person can approve, and lists them under Needs you", async () => {
  show([proposal], [
    join("s1", { expected: null, credentialId: null, cliApproving: true }),
    join("s2", { expected: { kind: "device", code: "dev1" }, credentialId: null, cliApproving: false }),
    join("s3", { expected: null, credentialId: null, cliApproving: false }),
    join("s4", { expected: { kind: "passkey", code: "pk1" }, credentialId: "cred", cliApproving: false }),
  ]);
  fireEvent.click(await screen.findByRole("button", { name: "Inbox, 3 waiting on you" }));
  const sheet = screen.getByRole("dialog", { name: "Inbox" });
  expect(await within(sheet).findByLabelText("1 step in shop/production need approval")).toBeTruthy();
  const joins = within(sheet).getByRole("region", { name: "Servers waiting to join" });
  expect(within(joins).getAllByRole("listitem").map((row) => row.querySelector(".font-medium")?.textContent)).toEqual(["s3", "s4"]);
});

it("shows no count when nothing waits", async () => {
  show([], [join("s1", { expected: null, credentialId: null, cliApproving: true })]);
  fireEvent.click(await screen.findByRole("button", { name: "Inbox" }));
  expect(await within(screen.getByRole("dialog", { name: "Inbox" })).findByText("Nothing needs you")).toBeTruthy();
});

it("drops joins it last read once no claim lives", async () => {
  show([], [join("s3", { expected: null, credentialId: null, cliApproving: false })], null);
  expect(await screen.findByRole("button", { name: "Inbox" })).toBeTruthy();
});

it("closes when a link inside leaves the page it opened on", async () => {
  const router = show([proposal], []);
  fireEvent.click(await screen.findByRole("button", { name: "Inbox, 1 waiting on you" }));
  expect(screen.getByRole("dialog", { name: "Inbox" })).toBeTruthy();
  await act(async () => { router.history.push("/b"); await router.load(); });
  await act(async () => { router.history.push("/a"); await router.load(); });
  expect(screen.queryByRole("dialog", { name: "Inbox" })).toBeNull();
});

it("opens on Needs you from an agent's approval link, and stays shut once closed", async () => {
  const router = show([proposal], [], undefined, "/a?inbox=needs-you");
  const sheet = await screen.findByRole("dialog", { name: "Inbox" });
  expect(await within(sheet).findByLabelText("1 step in shop/production need approval")).toBeTruthy();
  fireEvent.keyDown(sheet, { key: "Escape" });
  await vi.waitFor(() => expect(router.state.location.search).toEqual({}));
  await vi.waitFor(() => expect(screen.queryByRole("dialog", { name: "Inbox" })).toBeNull());
});
