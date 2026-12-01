// @vitest-environment jsdom
import { useState } from "react";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AgentButton, AgentColumn } from "./agent-sidebar";
import { pendingProposalsOptions, proposalOptions, type ProposalView } from "#/modules/proposals/proposals.queries";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(() => new Promise(() => {})));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });

// A Proposal waiting on a human: stop one Service.
const waiting: ProposalView = {
  id: "p1", status: "presented", project: "shop", environment: "production", environment_id: "e1",
  steps: [{ verb: "stop", service: "web", only: null, namespace: "shop-prod", runtime: "web" }],
  progress: [{ index: 1, verb: "stop", service: "web", state: "not_run", reason: null }], halt: null, reason: null,
  requested_by: "u1", withdrawn: false, mine: false, decides: true, asker: "Ada", connection: null, created_at: "2026-11-08T12:00:00.000Z", decided_at: null,
};

function show(pending: ProposalView[]) {
  const client = new QueryClient({ defaultOptions: { queries: { enabled: false, retry: false } } });
  client.setQueryData(pendingProposalsOptions("acme").queryKey, pending);
  for (const proposal of pending) client.setQueryData(proposalOptions("acme", proposal.id).queryKey, proposal);
  render(<QueryClientProvider client={client}><Agent client={client} /></QueryClientProvider>);
}

/** The top bar's Agent button and the column beside the page, sharing the Organization route's `chat` search param. */
function Agent({ client }: { client: QueryClient }) {
  const [chat, setChat] = useState<string>();
  return (
    <>
      <AgentButton organizationSlug="acme" chat={chat} onChat={setChat} />
      <AgentColumn organizationSlug="acme" collectionScope={{ queryClient: client, sessionId: "s", userId: "u" }}
        page={{ page: "architecture" }} chat={chat} onChat={setChat} />
    </>
  );
}

it("counts the proposals waiting on a human on the Agent button", () => {
  show([waiting]);
  expect(screen.getByRole("button", { name: "Agent, 1 approval waiting" }).textContent).toBe("Agent1 waiting");
  expect(screen.getByRole("status").textContent).toBe("1 approval waiting");
  cleanup();

  show([]);
  expect(screen.getByRole("button", { name: "Agent" }).textContent).toBe("Agent");
  expect(screen.getByRole("status").textContent).toBe("");
});

it("opens into the conversation and closes from the same button", { timeout: 20_000 }, async () => {
  show([waiting]);
  const toggle = screen.getByRole("button", { name: "Agent, 1 approval waiting" });
  expect(toggle.getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(toggle);
  // The first open loads the panel lazily, the chat client with it.
  const panel = await screen.findByRole("region", { name: "Ployz agent" }, { timeout: 15_000 });
  expect(within(panel).getByRole("heading", { name: "New chat" })).toBeTruthy();
  expect(within(panel).getByPlaceholderText("Ask about your servers…")).toBeTruthy();
  // The crumbs say where you are, and the Agent button is the only way out.
  expect(within(panel).queryByText(/acme/)).toBeNull();
  expect(within(panel).queryByRole("button", { name: /close/i })).toBeNull();
  // Open, the count moves into the thread, so the button stops counting.
  expect(toggle.getAttribute("aria-pressed")).toBe("true");
  expect(toggle.textContent).toBe("Agent");

  fireEvent.click(toggle);
  expect(screen.queryByRole("region", { name: "Ployz agent" })).toBeNull();
  expect(screen.getByRole("button", { name: "Agent, 1 approval waiting" }).getAttribute("aria-pressed")).toBe("false");
});

it("reopens the Organization's last thread", { timeout: 20_000 }, async () => {
  localStorage.setItem("ployz.agent.thread.acme", "thread-1");
  show([]);
  fireEvent.click(screen.getByRole("button", { name: "Agent" }));
  await screen.findByRole("region", { name: "Ployz agent" }, { timeout: 15_000 });
  fireEvent.click(screen.getByRole("button", { name: "Agent" }));
  fireEvent.click(screen.getByRole("button", { name: "Agent" }));
  expect(localStorage.getItem("ployz.agent.thread.acme")).toBe("thread-1");
});
