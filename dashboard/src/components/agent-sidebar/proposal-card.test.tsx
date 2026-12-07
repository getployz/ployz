// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { MachineId } from "@ployz/sdk";
import { afterEach, expect, it, vi } from "vitest";
import * as functions from "#/modules/proposals/proposals.functions";
import * as statement from "#/modules/proposals/proposal-statement";
import * as removals from "#/modules/machines/removal-approval";
import { ProposalCard } from "./proposal-card";
import type { ProposalView } from "#/modules/proposals/proposals.queries";

const decide = vi.spyOn(functions, "decideProposalServerFn");
const passkey = { credential_id: "c", authenticator_data: "a", client_data_json: "d", signature: "s" };
const sign = vi.spyOn(statement, "signProposal").mockResolvedValue({ passkey });
const removal = { body: "removal", signatures: [], assertions: [passkey] };
const signRemoval = vi.spyOn(removals, "signRemovalInOrganization").mockResolvedValue(removal);
afterEach(() => { cleanup(); decide.mockReset(); sign.mockClear(); signRemoval.mockClear(); });

const stop = { verb: "stop" as const, service: "web", only: null, namespace: "shop-prod-a1b2", runtime: "web" };
const m1 = "m1" as MachineId;
const restart = { verb: "restart" as const, service: "db", only: { machine: m1, name: "fra-1" }, namespace: "shop-prod-a1b2", runtime: "db" };
const start = { ...stop, verb: "start" as const };

const proposal: ProposalView = {
  id: "p1",
  status: "presented",
  project: "shop",
  environment: "production",
  environment_id: "e1",
  steps: [stop, restart, start],
  progress: [stop, restart, start].map((step, index) => ({ index: index + 1, verb: step.verb, service: step.service, state: "not_run" as const, reason: null })),
  halt: null,
  reason: null,
  requested_by: "u1",
  withdrawn: false,
  asker: "Ada", connection: null,
  created_at: "2026-11-08T12:00:00.000Z",
  decided_at: null,
};

function show(seed: ProposalView, label = "3 steps in shop/production need approval") {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  render(<QueryClientProvider client={client}><ProposalCard organizationSlug="acme" id={seed.id} seed={seed} /></QueryClientProvider>);
  return screen.getByLabelText(label);
}

it("lists every step in order, each on the servers' name for it, and what the plan takes away", () => {
  const card = show(proposal);
  const steps = within(card).getAllByRole("listitem").filter((item) => item.closest("ol") !== null);
  expect(steps.map((item) => item.textContent)).toEqual([
    "1.Stop webOn servers shop-prod-a1b2/web",
    "2.Restart db on fra-1On servers shop-prod-a1b2/db",
    "3.Start webOn servers shop-prod-a1b2/web",
  ]);
  expect(within(card).getByRole("list", { name: "Destroys" }).textContent).toBe("Stops service web until started againRestarts service db");
  expect(within(card).getByText(/Asked by Ada/)).toBeTruthy();
});

it("approves every step, then shows how far the plan got", async () => {
  const progress = proposal.progress.map((step, index) => ({ ...step, state: index === 0 ? "accepted" as const : "waiting" as const }));
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...proposal, status: "approved", progress, decided_at: "2026-11-08T12:01:00.000Z" } } as never);
  fireEvent.click(within(show(proposal)).getByRole("button", { name: "Approve all" }));
  await waitFor(() => expect(decide).toHaveBeenCalledWith({ data: { organizationSlug: "acme", id: "p1", decision: { approve: { seen: expect.any(String) } } } }));
  expect(sign).not.toHaveBeenCalled();
  const approved = await screen.findByLabelText("3 steps in shop/production approved");
  expect(within(approved).getAllByRole("listitem").map((item) => item.textContent)).toEqual(["1.Stop webStarting", "2.Restart db on fra-1Waiting", "3.Start webWaiting"]);
});

it("shows how far a decided plan got, and lets the card go", () => {
  const onDismiss = vi.fn();
  const progress = proposal.progress.map((step) => step.index === 1 ? { ...step, state: "done" as const }
    : step.index === 2 ? { ...step, state: "failed" as const, reason: "fra-1 didn't accept the approval." }
    : step);
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  const seed = { ...proposal, status: "approved" as const, progress, decided_at: "2026-11-08T12:01:00.000Z" };
  render(<QueryClientProvider client={client}><ProposalCard organizationSlug="acme" id={seed.id} seed={seed} onDismiss={onDismiss} /></QueryClientProvider>);
  const card = screen.getByLabelText("3 steps in shop/production approved");
  expect(within(card).getAllByRole("listitem").map((item) => item.textContent)).toEqual([
    "1.Stop webDone",
    "2.Restart db on fra-1Failed: fra-1 didn't accept the approval.",
    "3.Start webNot run",
  ]);
  fireEvent.click(within(card).getByRole("button", { name: "Dismiss" }));
  expect(onDismiss).toHaveBeenCalledTimes(1);
});

it("shows a renamed Service by the name the servers run, in the step and in what the plan takes away", () => {
  const renamed = { ...proposal, steps: [{ ...stop, runtime: "web-old" }, restart, start] };
  const card = show(renamed);
  expect(within(card).getAllByRole("listitem").filter((item) => item.closest("ol") !== null)[0]?.textContent).toBe("1.Stop web-old (web)On servers shop-prod-a1b2/web-old");
  expect(within(card).getByRole("list", { name: "Destroys" }).textContent).toBe("Stops service web-old (web) until started againRestarts service db");
});

it("dates a decided card by when it was asked, not when it was decided", () => {
  vi.useFakeTimers({ now: new Date("2026-11-08T12:10:00.000Z") });
  try {
    const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
    const seed = { ...proposal, status: "approved" as const, decided_at: "2026-11-08T12:09:50.000Z" };
    render(<QueryClientProvider client={client}><ProposalCard organizationSlug="acme" id={seed.id} seed={seed} /></QueryClientProvider>);
    const card = screen.getByLabelText("3 steps in shop/production approved");
    expect(within(card).getByText(/Asked by Ada/).textContent).toBe("Asked by Ada · 10 minutes ago");
  } finally {
    vi.useRealTimers();
  }
});

it("denies with the reason typed, and shows it once Cloud takes it", async () => {
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...proposal, status: "denied", reason: "not during the sale", decided_at: "2026-11-08T12:01:00.000Z" } } as never);
  const card = show(proposal);
  fireEvent.click(within(card).getByRole("button", { name: "Deny with a reason…" }));
  fireEvent.change(within(card).getByLabelText("Reason"), { target: { value: "not during the sale" } });
  fireEvent.click(within(card).getByRole("button", { name: "Deny" }));
  await waitFor(() => expect(decide).toHaveBeenCalledWith({ data: { organizationSlug: "acme", id: "p1", decision: { reject: { reason: "not during the sale" } } } }));
  const denied = await screen.findByLabelText("3 steps in shop/production denied");
  expect(within(denied).getByText("Denied")).toBeTruthy();
  expect(within(denied).getByText("not during the sale")).toBeTruthy();
  expect(within(denied).getAllByRole("listitem").map((item) => item.textContent)).toEqual(["1.Stop web", "2.Restart db on fra-1", "3.Start web"]);
});

const removing: ProposalView = {
  ...proposal,
  steps: [{ verb: "call", call: { act: { digest: "d", action: { action: "remove_server", server: { machine: m1, name: "fra-1" }, loss: null } } }, title: "Remove fra-1", effects: [], digest: "d" }] as never,
  progress: [{ index: 1, verb: "call", service: "", state: "not_run" as const, reason: null }] as never,
};

it("resends the same approval without a second passkey prompt when Cloud didn't answer", async () => {
  decide.mockRejectedValueOnce(new TypeError("Failed to fetch"));
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...removing, status: "approved", decided_at: "2026-11-08T12:01:00.000Z" } } as never);
  const card = show(removing, "Remove fra-1 need approval");
  fireEvent.click(within(card).getByRole("button", { name: /^Approve/ }));
  fireEvent.click(await within(card).findByRole("button", { name: "Try again" }));
  await waitFor(() => expect(decide).toHaveBeenCalledTimes(2));
  expect(decide.mock.calls[1]).toEqual(decide.mock.calls[0]);
  expect(signRemoval).toHaveBeenCalledTimes(1);
});

it("asks the passkey again after Cloud refuses the approval", async () => {
  decide.mockResolvedValueOnce({ ok: false, message: "Your servers don't trust that passkey. Use one they trust." } as never);
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...removing, status: "approved", decided_at: "2026-11-08T12:01:00.000Z" } } as never);
  const card = show(removing, "Remove fra-1 need approval");
  fireEvent.click(within(card).getByRole("button", { name: /^Approve/ }));
  await within(card).findByRole("alert");
  fireEvent.click(within(card).getByRole("button", { name: /^Approve/ }));
  await waitFor(() => expect(decide).toHaveBeenCalledTimes(2));
  expect(signRemoval).toHaveBeenCalledTimes(2);
});

it("shows Cloud's refusal and keeps waiting", async () => {
  decide.mockResolvedValueOnce({ ok: false, message: "It didn't run: fra-1 needs a newer Ployz to stop it. It's still waiting for approval." } as never);
  const card = show(proposal);
  fireEvent.click(within(card).getByRole("button", { name: "Approve all" }));
  expect((await within(card).findByRole("alert")).textContent).toBe("It didn't run: fra-1 needs a newer Ployz to stop it. It's still waiting for approval.");
  expect(within(card).getByRole("button", { name: "Approve all" })).toBeTruthy();
});

