// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import * as doors from "#/modules/ingress/doors.functions";
import * as ingress from "#/modules/ingress/doors.queries";
import * as members from "#/modules/organization/members.queries";
import { SwitchFlow } from "./switch-flow";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("keeps the token on Connect while setup runs on the servers, and shows why it failed there", async () => {
  vi.spyOn(ingress, "useClusterIngress").mockReturnValue(asTestDouble<ReturnType<typeof ingress.useClusterIngress>>()({ setup: null, change: null, foundedClosed: false, hasFirstServer: true }));
  vi.spyOn(members, "useMemberGate").mockReturnValue({ allowed: true, reason: undefined });
  vi.spyOn(doors, "listCloudflareZonesServerFn").mockResolvedValue({ zones: ["example.com"] });
  let refuseSetUp = (_error: Error) => {};
  vi.spyOn(doors, "setUpCloudflareServerFn").mockImplementation(() => new Promise((_, reject) => { refuseSetUp = reject; }));
  render(<QueryClientProvider client={new QueryClient()}><SwitchFlow scope={{ organizationSlug: "acme" }} to="tunnel" /></QueryClientProvider>);

  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  fireEvent.change(await screen.findByLabelText("Cloudflare API token"), { target: { value: "cfut_0123456789abcdefghij0123456789abcdefghij" } });
  fireEvent.click(screen.getByRole("button", { name: "Find zones" }));
  expect(within(await screen.findByLabelText("Zone")).getByText("example.com")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "Connect" }));
  await act(async () => { refuseSetUp(new Error("Cloudflare refused the token.")); });
  expect(screen.getByRole("alert").textContent).toBe("Cloudflare refused the token.");
  expect((screen.getByLabelText("Cloudflare API token") as HTMLInputElement).value).toBe("cfut_0123456789abcdefghij0123456789abcdefghij");
});
