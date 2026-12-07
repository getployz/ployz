// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { runningServersQueryOptions } from "#/modules/machines/forget-servers.queries";
import * as runtime from "#/providers/runtime-provider";
import type { UnreachableReason } from "#/modules/runtime/runtime.collection";
import { ServersUnreachable } from "./servers-unreachable";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderAs(role: "admin" | "member" | "support", reason: UnreachableReason | "needs_upgrade" | null = null, running: string[] = []) {
  vi.spyOn(runtime, "useClusterReleased").mockReturnValue(() => {});
  const queryClient = new QueryClient();
  queryClient.setQueryData(organizationMembersQueryOptions("ada").queryKey, {
    members: role === "support" ? [] : [{ name: "Linus", email: "linus@example.com", role, joined_at: "2026-01-01T00:00:00Z", you: true }],
    invites: [],
    mail: false,
    support: role === "support",
  });
  queryClient.setQueryData(runningServersQueryOptions("ada").queryKey, running);
  render(<QueryClientProvider client={queryClient}><ServersUnreachable organizationSlug="ada" reason={reason} /></QueryClientProvider>);
  return screen.queryByRole("button", { name: "Forget them and start over." });
}

it.each([null, "cluster_unreachable"] as const)("lets an admin forget the servers when Cloud can't reach them (%s)", (reason) => {
  expect(renderAs("admin", reason)?.hasAttribute("disabled")).toBe(false);
});

it("doesn't offer Forget while a server Cloud can't reach still reports to it", () => {
  expect(renderAs("admin", "cluster_unreachable", ["machine-1"])).toBeNull();
  expect(screen.getByText(/still running/)).toBeTruthy();
});

it("disables forgetting for a member, and says why", () => {
  expect(renderAs("member")?.hasAttribute("disabled")).toBe(true);
  expect(screen.getByText(/Only an owner or admin can forget them\./)).toBeTruthy();
});

it("lets support forget the servers, as Cloud does", () => {
  expect(renderAs("support")?.hasAttribute("disabled")).toBe(false);
});

it.each([
  ["older_relay", /runs an older Ployz that Ployz Cloud can’t reach through the relay/],
  ["predates_sealing", /runs a Ployz older than 0\.3\.3/],
] as const)("points a Server on an older Ployz (%s) to its upgrade over SSH, not to Forget", (reason, why) => {
  expect(renderAs("admin", reason)).toBeNull();
  expect(screen.getByText("Upgrade your server over SSH")).toBeTruthy();
  expect(screen.getByText(why)).toBeTruthy();
  expect(screen.getByText((_, element) => element?.tagName === "CODE" && /\bployz\b/.test(element.textContent ?? ""))).toBeTruthy();
});

it("says a Server waiting for the cluster's key is used once a key holder is back, not to Forget it", () => {
  expect(renderAs("admin", "awaits_key")).toBeNull();
  expect(screen.getByText("Waiting for a server that holds your cluster’s key")).toBeTruthy();
  expect(screen.getByText(/uses it once a server that holds the key is back online/)).toBeTruthy();
});

it.each([["admin", false], ["member", true]] as const)("offers a %s Cloud's upgrade for an entry without live status, beside SSH", (role, disabled) => {
  expect(renderAs(role, "needs_upgrade")).toBeNull();
  expect(screen.getByRole("button", { name: "Upgrade servers" }).hasAttribute("disabled")).toBe(disabled);
  expect(screen.getByText((_, element) => element?.tagName === "CODE" && /\bployz\b/.test(element.textContent ?? ""))).toBeTruthy();
});
