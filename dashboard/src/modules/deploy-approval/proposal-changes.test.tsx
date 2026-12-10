// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, expect, it, vi } from "vitest";
import { PICKED } from "./approval-dialog.verify-fixture";
import * as tap from "./deploy-tap.functions";
import { ProposalChanges } from "./proposal-changes";

const plan = vi.spyOn(tap, "prepareDeployTapServerFn");
afterEach(() => { cleanup(); plan.mockReset(); });

it("shows the commit a proposal picks, as its approval page does", async () => {
  plan.mockResolvedValue({ kind: "plan", plan: { version: "7:3:t", namespace: "shop-prod-a1b2", picks: PICKED }, tap: { kind: "off" } } as never);
  const command = { command: "admit" as const, admit: "deploy" as const, id: "d1", environment: { project: "shop", environment: "production" }, services: ["web"], version: "7:3:t" };
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <ProposalChanges organizationSlug="acme" id="p1" command={command} />
    </QueryClientProvider>,
  );

  expect((await screen.findAllByText("3f2a91c")).length).toBeGreaterThan(0);
  expect(screen.getAllByText("9c1d0e4").length).toBeGreaterThan(0);
});
