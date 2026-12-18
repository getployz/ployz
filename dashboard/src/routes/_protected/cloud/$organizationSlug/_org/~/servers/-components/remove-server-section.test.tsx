// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as functions from "#/modules/machines/machine-removal.functions";
import * as attempts from "#/modules/machines/machine-removal.queries";
import * as approval from "#/modules/machines/removal-approval";
import { approved } from "#/modules/passkeys/browser-session.test-fixture";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import * as runtime from "#/providers/runtime-provider";
import { RemoveServerSection } from "./remove-server-section";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const machine: RuntimeMachineRecord = {
  id: "1".repeat(32), name: "web-1", subnet: null, joinedAt: null, publicIp: null, acceptsIngress: true, endpoints: [], acceptsBuilds: false, acceptsServices: true,
  storage: "pool", buildConcurrency: null, region: null, labels: {}, effectiveBuildConcurrency: 1, building: false, daemonVersion: "0.3.0-beta.2", capabilities: [],
  sealing: null, degraded: null, hostPosture: null, membership: "down", heard: "answered", unanswered: false, observedContainerCount: 0, observedAt: "2026-10-14T00:00:00Z",
};

async function renderOffline(last = false) {
  vi.spyOn(runtime, "useClusterReleased").mockReturnValue(() => {});
  const root = createRootRoute({
    component: () => <RemoveServerSection machine={machine} organizationSlug="ada" last={last} offline hint={null} gate={{ allowed: true, reason: undefined }} />,
  });
  const router = createRouter({ routeTree: root, history: createMemoryHistory({ initialEntries: ["/"] }) });
  render(<QueryClientProvider client={new QueryClient()}><RouterProvider router={router} /></QueryClientProvider>);
  return screen.findByRole("button", { name: "Forget server" });
}

it("says what forgetting does, and that volumes only on the server may be lost when it can't list them", async () => {
  fireEvent.click(await renderOffline());
  const dialog = await screen.findByRole("alertdialog", { name: "Forget web-1?" });
  expect(dialog.textContent).toContain("web-1 leaves your cluster. Any volumes only on web-1 will be lost.");
  expect(dialog.textContent).not.toContain("Use mirror");
});

async function typedForget() {
  vi.spyOn(functions, "loadMachineDataLossServerFn").mockRejectedValue(new Error("offline"));
  let asked = 0;
  const sign = vi.spyOn(approval, "signRemovalInOrganization")
    .mockImplementation(async () => approved({ body: `removal ${asked += 1}`, signatures: [], assertions: [] }));
  fireEvent.click(await renderOffline());
  const dialog = await screen.findByRole("alertdialog", { name: "Forget web-1?" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Type web-1 to confirm" }), { target: { value: "web-1" } });
  await waitFor(() => expect(within(dialog).getByRole("button", { name: "Forget" }).hasAttribute("disabled")).toBe(false));
  return { dialog, sign };
}

it("tries a forget that didn't reach Ployz Cloud again with the same approval, asking the passkey once", async () => {
  const forget = vi.spyOn(functions, "forgetServerServerFn").mockRejectedValueOnce(new TypeError("Failed to fetch")).mockResolvedValue({ id: "attempt" });
  vi.spyOn(attempts, "waitForMachineRemoveAttempt").mockResolvedValue("aborted");
  const { dialog, sign } = await typedForget();

  fireEvent.click(within(dialog).getByRole("button", { name: "Forget" }));
  fireEvent.click(await within(dialog).findByRole("button", { name: "Try again" }));

  await waitFor(() => expect(forget).toHaveBeenCalledTimes(2));
  expect(forget.mock.calls[1]?.[0].data.approval).toBe(forget.mock.calls[0]?.[0].data.approval);
  expect(forget.mock.calls[0]?.[0].data.approval).toContain("removal 1");
  expect(sign).toHaveBeenCalledTimes(1);
});

it("sends a passkey the servers don't trust to Security, and asks it again on the next try", async () => {
  const forget = vi.spyOn(functions, "forgetServerServerFn").mockResolvedValue({ id: "attempt" });
  vi.spyOn(attempts, "waitForMachineRemoveAttempt").mockRejectedValueOnce(new Error("approval refused: the passkey is not approved on this Machine")).mockResolvedValue("aborted");
  const { dialog, sign } = await typedForget();

  fireEvent.click(within(dialog).getByRole("button", { name: "Forget" }));
  expect((await within(dialog).findByRole("link", { name: "Open Security" })).getAttribute("href")).toContain("from=server");
  fireEvent.click(within(dialog).getByRole("button", { name: "Forget" }));

  await waitFor(() => expect(forget).toHaveBeenCalledTimes(2));
  expect(sign).toHaveBeenCalledTimes(2);
});
