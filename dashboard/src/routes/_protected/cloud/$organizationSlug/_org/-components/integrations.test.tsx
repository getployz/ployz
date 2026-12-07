// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ReactNode } from "react";
import * as approvedKey from "#/modules/private-access/approved-key";
import * as functions from "#/modules/private-access/private-access.functions";
import { machineId } from "#/test/ids";
import { TailscaleSection } from "./integrations";

type Changed = Awaited<ReturnType<typeof functions.setPrivateAccessServerFn>>;
type Observed = NonNullable<Awaited<ReturnType<typeof functions.observePrivateAccessServerFn>>>;

const KEY = "tskey-auth-kTEST-notarealkey0123456789";
const FRA = machineId("f");
const AMS = machineId("a");
let observed: Observed;

const servers = (fra: "running" | "stopped" | "none", ams: "running" | "stopped" | "none"): Observed => ({
  servers: [{ id: FRA, name: "fra-1", router: fra }, { id: AMS, name: "ams-1", router: ams }],
  partial: false,
});

let changing: (() => Promise<Changed>) | null = null;

// What this browser sends instead of the key: a stand-in for the key sealed to the Cluster, and the passkey's approval of it.
const ON = {
  sealed_auth_key: "c2VhbGVk",
  approval: { passkey: { body: '{"signer":"passkey"}', assertion: { credential_id: "AQID", authenticator_data: "AQID", client_data_json: "AQID", signature: "AQID" } } },
} satisfies Awaited<ReturnType<typeof approvedKey.sealAndApprove>>;

beforeEach(() => {
  vi.spyOn(functions, "observePrivateAccessServerFn").mockImplementation(() => Promise.resolve(observed));
  vi.spyOn(functions, "setPrivateAccessServerFn").mockImplementation(() => changing?.() ?? Promise.reject(new Error("no Connect expected")));
  vi.spyOn(approvedKey, "sealAndApprove").mockImplementation(() => Promise.resolve(ON));
});

afterEach(() => {
  cleanup();
  changing = null;
  vi.restoreAllMocks();
});

async function show(page: () => ReactNode = () => <TailscaleSection organizationSlug="acme" editable />) {
  const router = createRouter({ routeTree: createRootRoute({ component: page }), history: createMemoryHistory() });
  await router.load();
  const client = new QueryClient();
  render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
  await waitFor(() => expect(client.isFetching()).toBe(0));
}

const rowOf = (name: string) => within(screen.getByRole("list", { name: "Routers" })).getByText(name).closest("li") as HTMLElement;

async function connect(changed: Changed, then: Observed, button = "Connect") {
  changing = () => {
    observed = then;
    return Promise.resolve(changed);
  };
  fireEvent.click(screen.getByRole("button", { name: button }));
  fireEvent.change(screen.getByLabelText("Auth key"), { target: { value: KEY } });
  await act(async () => { fireEvent.submit(screen.getByLabelText("Auth key").closest("form") as HTMLFormElement); });
}

it("reads partly connected while a Server has no router, and connects it without turning the others off", async () => {
  observed = servers("running", "none");
  await show();

  expect(screen.getByText("Partly connected")).toBeTruthy();
  expect(within(rowOf("ams-1")).getByText("No router")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Turn off" })).toBeTruthy();

  await connect({ servers: [{ id: FRA, name: "fra-1", router: true }, { id: AMS, name: "ams-1", router: true }], failures: [] }, servers("running", "running"));

  expect(await screen.findByText("Connected")).toBeTruthy();
  expect(functions.setPrivateAccessServerFn).toHaveBeenCalledOnce();
  expect(approvedKey.sealAndApprove).toHaveBeenCalledWith(expect.anything(), "acme", KEY);
  expect(functions.setPrivateAccessServerFn).toHaveBeenCalledWith({ data: { organizationSlug: "acme", to: "on", on: ON } });
});

it("sends nothing when the passkey doesn't approve the key, and says why on the form", async () => {
  observed = servers("none", "none");
  await show();
  vi.mocked(approvedKey.sealAndApprove).mockRejectedValueOnce(new approvedKey.KeyNotApproved("Your passkey didn't answer. Try again."));

  await connect({ servers: [], failures: [] }, servers("none", "none"));

  expect(await screen.findByText("Your passkey didn't answer. Try again.")).toBeTruthy();
  expect(functions.setPrivateAccessServerFn).not.toHaveBeenCalled();
});

it("resends the same approval without asking the passkey again when Cloud didn't answer", async () => {
  observed = servers("none", "none");
  await show();
  const set = vi.mocked(functions.setPrivateAccessServerFn);
  set.mockRejectedValueOnce(new TypeError("Failed to fetch"));
  fireEvent.click(screen.getByRole("button", { name: "Connect" }));
  fireEvent.change(screen.getByLabelText("Auth key"), { target: { value: KEY } });
  await act(async () => { fireEvent.submit(screen.getByLabelText("Auth key").closest("form") as HTMLFormElement); });

  changing = () => {
    observed = servers("running", "running");
    return Promise.resolve({ servers: [{ id: FRA, name: "fra-1", router: true }, { id: AMS, name: "ams-1", router: true }], failures: [] });
  };
  await act(async () => { fireEvent.click(await screen.findByRole("button", { name: "Try again" })); });

  expect(await screen.findByText("Connected")).toBeTruthy();
  expect(set).toHaveBeenCalledTimes(2);
  expect(set.mock.calls[1]).toEqual(set.mock.calls[0]);
  expect(approvedKey.sealAndApprove).toHaveBeenCalledOnce();
});

it("asks the passkey again after the Servers refuse the approval", async () => {
  observed = servers("none", "none");
  await show();
  const set = vi.mocked(functions.setPrivateAccessServerFn);
  set.mockRejectedValueOnce({ _tag: "PublicError", code: "VALIDATION_FAILED", message: "fra-1 refused: the passkey is not approved on this Machine" });
  fireEvent.click(screen.getByRole("button", { name: "Connect" }));
  fireEvent.change(screen.getByLabelText("Auth key"), { target: { value: KEY } });
  await act(async () => { fireEvent.submit(screen.getByLabelText("Auth key").closest("form") as HTMLFormElement); });

  expect(await screen.findByRole("link", { name: "Open Security" })).toBeTruthy();
  changing = () => Promise.resolve({ servers: [], failures: [] });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Connect" })); });

  expect(approvedKey.sealAndApprove).toHaveBeenCalledTimes(2);
});

it("keeps the key and points to Security when a Server doesn't trust the passkey", async () => {
  observed = servers("none", "none");
  await show();

  await connect({ servers: [], failures: [{ id: FRA, name: "fra-1", problem: "not_running", message: "fra-1 joins a tailnet only with your approval: the passkey is not approved on this Machine" }] }, servers("none", "none"));

  expect(await screen.findByRole("link", { name: "Open Security" })).toBeTruthy();
  expect((screen.getByLabelText("Auth key") as HTMLInputElement).value).toBe(KEY);
});

it("calls a Server that didn't answer Connect running once it reports its router running, not refused", async () => {
  observed = servers("none", "none");
  await show();

  const unanswered = { id: AMS, name: "ams-1", message: "ams-1 didn't answer.", problem: "unreachable" } as const;
  await connect({ servers: [{ id: FRA, name: "fra-1", router: true }], failures: [unanswered] }, servers("running", "running"));

  expect(await screen.findByText("Connected")).toBeTruthy();
  expect(within(rowOf("ams-1")).getByText("Running")).toBeTruthy();
  expect(screen.queryByText("Key refused")).toBeNull();
  expect(screen.queryByText("ams-1 didn't answer.")).toBeNull();
});

it("keeps a refused key marked on a router Docker still lists as running", async () => {
  observed = servers("none", "none");
  await show();

  const refused = (id: typeof FRA, name: string) => ({ id, name, message: `Tailscale refused the auth key on ${name}.`, problem: "key_refused" }) as const;
  await connect({ servers: [{ id: FRA, name: "fra-1", router: false }, { id: AMS, name: "ams-1", router: false }], failures: [refused(FRA, "fra-1"), refused(AMS, "ams-1")] }, servers("running", "running"));

  expect(await screen.findByText("Not connected")).toBeTruthy();
  expect(within(rowOf("fra-1")).getByText("Key refused")).toBeTruthy();
  expect(within(rowOf("ams-1")).getByText("Key refused")).toBeTruthy();
  expect(screen.getByText("Tailscale refused the auth key on ams-1.")).toBeTruthy();
});
