// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { runningServersQueryOptions } from "#/modules/machines/forget-servers.queries";
import * as forgetFunctions from "#/modules/machines/forget-servers.functions";
import * as runtime from "#/providers/runtime-provider";
import type { UnreachableReason } from "#/modules/runtime/runtime.collection";
import { ServersUnreachable } from "./servers-unreachable";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

async function renderAs(role: "admin" | "member" | "support", reason: UnreachableReason | "needs_upgrade" | null = null, running: string[] = []) {
  vi.spyOn(runtime, "useClusterReleased").mockReturnValue(() => {});
  const read = vi.spyOn(forgetFunctions, "runningServersServerFn").mockResolvedValue(running);
  const queryClient = new QueryClient();
  queryClient.setQueryData(organizationMembersQueryOptions("ada").queryKey, {
    members: role === "support" ? [] : [{ name: "Linus", email: "linus@example.com", role, joined_at: "2026-01-01T00:00:00Z", you: true }],
    invites: [],
    mail: false,
    support: role === "support",
  });
  queryClient.setQueryData(runningServersQueryOptions("ada").queryKey, []);
  render(<QueryClientProvider client={queryClient}><ServersUnreachable organizationSlug="ada" reason={reason} /></QueryClientProvider>);
  if (reason === null || reason === "cluster_unreachable") {
    await waitFor(() => expect(read).toHaveBeenCalled());
    await waitFor(() => expect(queryClient.getQueryState(runningServersQueryOptions("ada").queryKey)?.fetchStatus).toBe("idle"));
  }
  return screen.queryByRole("button", { name: "Forget them and start over." });
}

it.each([null, "cluster_unreachable"] as const)("lets an admin forget the servers when Cloud can't reach them (%s)", async (reason) => {
  expect((await renderAs("admin", reason))?.hasAttribute("disabled")).toBe(false);
});

it("doesn't offer Forget while a server Cloud can't reach still reports to it", async () => {
  expect(await renderAs("admin", "cluster_unreachable", ["machine-1"])).toBeNull();
  expect(screen.getByText(/still running/)).toBeTruthy();
});

it("doesn't offer Forget from a cached empty read until this view's own read lands", () => {
  vi.spyOn(runtime, "useClusterReleased").mockReturnValue(() => {});
  vi.spyOn(forgetFunctions, "runningServersServerFn").mockReturnValue(new Promise(() => {}) as never);
  const queryClient = new QueryClient();
  queryClient.setQueryData(runningServersQueryOptions("ada").queryKey, []);
  render(<QueryClientProvider client={queryClient}><ServersUnreachable organizationSlug="ada" reason="cluster_unreachable" /></QueryClientProvider>);
  expect(screen.queryByRole("button", { name: "Forget them and start over." })).toBeNull();
});

it("disables forgetting for a member, and says why", async () => {
  expect((await renderAs("member"))?.hasAttribute("disabled")).toBe(true);
  expect(screen.getByText(/Only an owner or admin can forget them\./)).toBeTruthy();
});

it("lets support forget the servers, as Cloud does", async () => {
  expect((await renderAs("support"))?.hasAttribute("disabled")).toBe(false);
});

it.each([
  ["older_relay", /runs an older Ployz that Ployz Cloud can’t reach through the relay/],
  ["predates_sealing", /runs a Ployz older than 0\.3\.3/],
] as const)("points a Server on an older Ployz (%s) to its upgrade over SSH, not to Forget", async (reason, why) => {
  expect(await renderAs("admin", reason)).toBeNull();
  expect(screen.getByText("Upgrade your server over SSH")).toBeTruthy();
  expect(screen.getByText(why)).toBeTruthy();
  expect(screen.getByText((_, element) => element?.tagName === "CODE" && /\bployz\b/.test(element.textContent ?? ""))).toBeTruthy();
});

it("says a Server waiting for the cluster's key is used once a key holder is back, or recovered from the computer, not to Forget it", async () => {
  expect(await renderAs("admin", "awaits_key")).toBeNull();
  expect(screen.getByText("Waiting for a server that holds your cluster’s key")).toBeTruthy();
  expect(screen.getByText(/uses it once a server that holds the key is back online/)).toBeTruthy();
  expect(screen.getByText((_, element) => element?.tagName === "CODE" && /^ployz recover --connect ssh:\/\//.test(element.textContent ?? ""))).toBeTruthy();
});

it.each([["admin", false], ["member", true]] as const)("offers a %s Cloud's upgrade for an entry without live status, beside SSH", async (role, disabled) => {
  expect(await renderAs(role, "needs_upgrade")).toBeNull();
  expect(screen.getByRole("button", { name: "Upgrade servers" }).hasAttribute("disabled")).toBe(disabled);
  expect(screen.getByText((_, element) => element?.tagName === "CODE" && /\bployz\b/.test(element.textContent ?? ""))).toBeTruthy();
});
