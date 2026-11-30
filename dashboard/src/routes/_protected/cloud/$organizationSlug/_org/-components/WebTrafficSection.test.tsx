// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import * as doors from "#/modules/ingress/doors.functions";
import * as ingress from "#/modules/ingress/doors.queries";
import * as members from "#/modules/organization/members.queries";
import { WebTrafficSection } from "./WebTrafficSection";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("keeps the Cloudflare dialog through Escape while setup runs on the servers, and shows why it failed there", async () => {
  vi.spyOn(ingress, "useClusterIngress").mockReturnValue(asTestDouble<ReturnType<typeof ingress.useClusterIngress>>()({ setup: null, change: null, foundedClosed: false, hasFirstServer: true }));
  vi.spyOn(members, "useMemberGate").mockReturnValue({ allowed: true, reason: undefined });
  vi.spyOn(doors, "listCloudflareZonesServerFn").mockResolvedValue({ zones: ["example.com"] });
  let refuseSetUp = (_error: Error) => {};
  vi.spyOn(doors, "setUpCloudflareServerFn").mockImplementation(() => new Promise((_, reject) => { refuseSetUp = reject; }));
  render(<QueryClientProvider client={new QueryClient()}><WebTrafficSection organizationSlug="acme" /></QueryClientProvider>);

  fireEvent.click(screen.getByRole("button", { name: "Set up" }));
  fireEvent.change(await screen.findByLabelText("Cloudflare API token"), { target: { value: "cf-token" } });
  fireEvent.click(screen.getByRole("button", { name: "Find zones" }));
  expect((await screen.findByLabelText<HTMLInputElement>("Zone")).value).toBe("example.com");

  fireEvent.click(screen.getByRole("button", { name: "Set up" }));
  fireEvent.keyDown(screen.getByLabelText("Zone"), { key: "Escape" });
  await act(async () => { refuseSetUp(new Error("Cloudflare refused the token.")); });
  expect(screen.getByRole("alert").textContent).toBe("Cloudflare refused the token.");
  expect(screen.getByLabelText("Cloudflare API token")).toBeTruthy();
});
