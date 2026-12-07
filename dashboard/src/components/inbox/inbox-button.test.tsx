// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { PendingJoin } from "#/modules/machines/add-server/join-approval";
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

function show(proposals: ProposalView[], joins: PendingJoin[]) {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  const liveUntil = new Date(Date.now() + 60_000);
  client.setQueryData(pendingProposalsOptions("acme").queryKey, proposals);
  for (const each of proposals) client.setQueryData(proposalOptions("acme", each.id).queryKey, each);
  client.setQueryData(claimsLiveQueryOptions("acme").queryKey, liveUntil);
  client.setQueryData(pendingJoinsQueryOptions("acme", liveUntil).queryKey, joins);
  render(<QueryClientProvider client={client}><InboxButton organizationSlug="acme" /></QueryClientProvider>);
}

it("counts the proposals and the joins this person can approve, and lists them under Needs you", () => {
  show([proposal], [
    join("s1", { expected: null, credentialId: null, cliApproving: true }),
    join("s2", { expected: { kind: "device", code: "dev1" }, credentialId: null, cliApproving: false }),
    join("s3", { expected: null, credentialId: null, cliApproving: false }),
    join("s4", { expected: { kind: "passkey", code: "pk1" }, credentialId: "cred", cliApproving: false }),
  ]);
  fireEvent.click(screen.getByRole("button", { name: "Inbox, 3 waiting on you" }));
  const sheet = screen.getByRole("dialog", { name: "Inbox" });
  expect(within(sheet).getByLabelText("1 step in shop/production need approval")).toBeTruthy();
  const joins = within(sheet).getByRole("region", { name: "Servers waiting to join" });
  expect(within(joins).getAllByRole("listitem").map((row) => row.querySelector(".font-medium")?.textContent)).toEqual(["s3", "s4"]);
});

it("shows no count when nothing waits", () => {
  show([], [join("s1", { expected: null, credentialId: null, cliApproving: true })]);
  fireEvent.click(screen.getByRole("button", { name: "Inbox" }));
  expect(within(screen.getByRole("dialog", { name: "Inbox" })).getByText("Nothing needs you")).toBeTruthy();
});
