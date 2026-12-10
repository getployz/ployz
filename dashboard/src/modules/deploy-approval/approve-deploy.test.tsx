// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { approved } from "#/modules/passkeys/browser-session.test-fixture";
import * as statement from "#/modules/proposals/proposal-statement";
import * as functions from "#/modules/proposals/proposals.functions";
import { proposalOptions, type ProposalView } from "#/modules/proposals/proposals.queries";
import { ApproveDeploy } from "./approve-deploy";
import * as tap from "./deploy-tap.functions";

const decide = vi.spyOn(functions, "decideProposalServerFn");
const passkey = { credential_id: "c", authenticator_data: "a", client_data_json: "d", signature: "s" };
const sign = vi.spyOn(statement, "signProposal").mockResolvedValue(approved({ passkey }));
const plan = vi.spyOn(tap, "prepareDeployTapServerFn");
afterEach(() => { cleanup(); decide.mockReset(); sign.mockClear(); plan.mockReset(); });

const command = { command: "admit" as const, admit: "deploy" as const, id: "d1", environment: { project: "shop", environment: "production" }, services: ["web"], version: "7:3:t" };

const proposal: ProposalView = {
  id: "p1",
  status: "presented",
  project: "shop",
  environment: "production",
  environment_id: "e1",
  steps: [{ verb: "deploy", deploy: { command, asked: "digest" } }],
  progress: [{ index: 1, verb: "deploy", service: "web", state: "not_run", reason: null }],
  halt: null,
  reason: null,
  requested_by: "u1",
  withdrawn: false,
  asker: "Ada", connection: null,
  created_at: "2026-11-08T12:00:00.000Z",
  decided_at: null,
};

function show(shown: ProposalView = proposal) {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  client.setQueryData(proposalOptions("acme", "p1").queryKey, shown);
  plan.mockResolvedValue({ kind: "plan", plan: { version: "7:3:t", namespace: "shop-prod-a1b2" }, tap: { kind: "off" } } as never);
  render(<QueryClientProvider client={client}><ApproveDeploy organizationSlug="acme" id="p1" /></QueryClientProvider>);
  return client;
}

it("resends the same approval without a second passkey prompt when Cloud didn't answer", async () => {
  decide.mockRejectedValueOnce(new TypeError("Failed to fetch"));
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...proposal, status: "approved" } } as never);
  const client = show();
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  fireEvent.click(await screen.findByRole("button", { name: "Try again" }));
  await vi.waitFor(() => expect(client.getQueryData<ProposalView>(proposalOptions("acme", "p1").queryKey)?.status).toBe("approved"));
  expect(decide).toHaveBeenCalledTimes(2);
  expect(decide.mock.calls[1]).toEqual(decide.mock.calls[0]);
  expect(sign).toHaveBeenCalledTimes(1);
});

it("plans again and asks the passkey again after Cloud refuses the approval", async () => {
  decide.mockResolvedValueOnce({ ok: false, message: "Your servers don't trust that passkey. Use one they trust." } as never);
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...proposal, status: "approved" } } as never);
  const client = show();
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  await screen.findByText("Your servers don't trust that passkey. Use one they trust.");
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  await vi.waitFor(() => expect(client.getQueryData<ProposalView>(proposalOptions("acme", "p1").queryKey)?.status).toBe("approved"));
  expect(plan).toHaveBeenCalledTimes(2);
  expect(sign).toHaveBeenCalledTimes(2);
});

it("asks to type the environment after signing a Deploy that accepts a Volume loss its review doesn't name, and approves only then", async () => {
  decide.mockResolvedValueOnce({ ok: true, proposal: { ...proposal, status: "approved" } } as never);
  show({ ...proposal, steps: [{ verb: "deploy", deploy: { command: { ...command, accept_volume_loss: ["data"] }, asked: "digest" } }] });
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));

  expect(await screen.findByText("data")).toBeTruthy();
  expect(sign).toHaveBeenCalledTimes(1);
  expect(decide).not.toHaveBeenCalled();
  fireEvent.change(screen.getByPlaceholderText("shop/production"), { target: { value: "shop/production" } });
  fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Deploy" }));
  await vi.waitFor(() => expect(decide).toHaveBeenCalledTimes(1));
  expect(sign).toHaveBeenCalledTimes(1);
});
