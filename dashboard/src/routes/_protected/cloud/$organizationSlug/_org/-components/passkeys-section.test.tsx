// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { Suspense, type ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import * as passkeyFunctions from "#/modules/passkeys/passkeys.functions";
import type { PasskeysView } from "#/modules/passkeys/passkeys.queries";
import { PasskeyList, PasskeysSection } from "./passkeys-section";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** A browser whose authenticator makes a passkey at once. */
function stubAuthenticator() {
  const bytes = new ArrayBuffer(1);
  vi.stubGlobal("PublicKeyCredential", function PublicKeyCredential() {});
  vi.stubGlobal("navigator", Object.assign(Object.create(navigator), { credentials: { create: async () => ({
    id: "new", rawId: bytes, type: "public-key", response: { attestationObject: bytes, clientDataJSON: bytes }, getClientExtensionResults: () => ({}),
  }) } }));
}

/** `reads` answer the list's reads in turn; later ones find no passkeys. */
async function renderAs(access: "member" | "support", ...reads: Promise<PasskeysView>[]) {
  const list = vi.spyOn(passkeyFunctions, "listPasskeysServerFn").mockResolvedValue({ observed: true, approveFrom: null, canAsk: false, passkeys: [], devices: [] });
  for (const read of reads) list.mockReturnValueOnce(read);
  const root = createRootRoute();
  const signedIn = createRoute({ getParentRoute: () => root, id: "_protected" });
  const organization = createRoute({
    getParentRoute: () => signedIn,
    path: "cloud/$organizationSlug",
    loader: () => ({ organizationId: "org-acme", access }),
    component: () => (
      <Suspense fallback="loading">
        <h1>Account</h1>
        <PasskeysSection />
      </Suspense>
    ),
  });
  const router = createRouter({
    routeTree: root.addChildren([signedIn.addChildren([organization])]),
    history: createMemoryHistory({ initialEntries: ["/cloud/acme"] }),
  });
  await router.load();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}><RouterProvider router={router} /></QueryClientProvider>);
  await screen.findByRole("heading", { name: "Account" });
  return list;
}

it.each([
  ["it was filed", () => Promise.resolve({ code: "bbbbbbbbbb" })],
  ["its answer was lost on the way back", () => Promise.reject(new Error("network"))],
])("lists a passkey added while the list was still loading, when %s", async (_, finish) => {
  stubAuthenticator();
  vi.spyOn(passkeyFunctions, "beginPasskeyServerFn").mockResolvedValue(asTestDouble<Awaited<ReturnType<typeof passkeyFunctions.beginPasskeyServerFn>>>()({
    challenge: "AA", user: { id: "AA", name: "ada@example.com", displayName: "Ada" }, rp: { name: "Ployz" }, pubKeyCredParams: [],
  }));
  vi.spyOn(passkeyFunctions, "finishPasskeyServerFn").mockImplementation(finish);
  const trusted = (code: string) => ({ code, checkCode: `${code}xxxxxxxxxx`, installLine: `pk1_${code}`, account: "ada@example.com", createdAt: "2026-11-07T09:00:00.000Z", recovery: false, asked: false, servers: [{ server: "web-1", approval: { by: "server" as const } }] });
  let answerFirst = () => {};
  await renderAs("member",
    // The page's first read, still waiting on a Server when the new passkey is filed.
    new Promise((resolve) => { answerFirst = () => resolve({ observed: true, approveFrom: null, canAsk: false, passkeys: [trusted("aaaaaaaaaa")], devices: [] }); }),
    Promise.resolve({ observed: true, approveFrom: null, canAsk: false, passkeys: [trusted("aaaaaaaaaa"), trusted("bbbbbbbbbb")], devices: [] }));

  fireEvent.click(await screen.findByRole("button", { name: "Add passkey" }));
  await waitFor(() => expect(passkeyFunctions.finishPasskeyServerFn).toHaveBeenCalled());
  await act(async () => answerFirst());

  expect(await screen.findByText("bbbbbbbbbbxxxxxxxxxx")).toBeDefined();
});

it("hides passkeys from a support visit without asking for them", async () => {
  const list = await renderAs("support");
  expect(screen.queryByRole("heading", { name: "Passkeys" })).toBeNull();
  expect(list).not.toHaveBeenCalled();
});

const renderList = (list: ReactNode) =>
  render(<QueryClientProvider client={new QueryClient()}>{list}</QueryClientProvider>);

it("gives one command that approves a passkey on every server, from the device of yours they trust", () => {
  const passkey = { code: "q3x7mfk2pa", checkCode: "q3x7m-fk2pa-b4c5d-e6f7g", installLine: "pk1_q3x7m", account: "ada@example.com", createdAt: "2026-11-07T09:00:00.000Z", recovery: false, asked: false };
  const servers = Array.from({ length: 91 }, (_, index) => ({ server: `web-${index}`, approval: null }));
  renderList(<PasskeyList organizationSlug="acme" view={{
    observed: true,
    approveFrom: { device: "dddddddddd", lastActiveAt: "2026-11-07T08:00:00.000Z" },
    canAsk: false,
    passkeys: [{ ...passkey, servers }],
    devices: [],
  }} />);
  expect(screen.getByText("Not trusted yet")).toBeDefined();
  expect(screen.getByText("ployz device approve q3x7m-fk2pa-b4c5d-e6f7g")).toBeDefined();
  expect(screen.getByText("dddddddddd")).toBeDefined();
  expect(screen.queryByText("web-1")).toBeNull();
  expect(screen.queryByRole("button", { name: "Ask to be trusted" })).toBeNull();
  expect(screen.queryByText("sudo ployz key add pk1_q3x7m")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /each server/ }));
  expect(screen.getByText("sudo ployz key add pk1_q3x7m")).toBeDefined();
  cleanup();

  renderList(<PasskeyList organizationSlug="acme" view={{ observed: true, approveFrom: null, canAsk: true, passkeys: [{ ...passkey, servers: [
    { server: "web-1", approval: { by: "server" } },
    { server: "web-2", approval: null },
  ] }], devices: [] }} />);
  expect(screen.getByText("Trusted on 1 of 2 servers")).toBeDefined();
  expect(screen.getByText("Approve it from a device your servers trust:")).toBeDefined();
  expect(screen.getByText("ployz device approve q3x7m-fk2pa-b4c5d-e6f7g")).toBeDefined();
  expect(screen.getByText("sudo ployz key add pk1_q3x7m")).toBeDefined();
  expect(screen.getByRole("button", { name: "Ask to be trusted" })).toBeDefined();
  cleanup();

  renderList(<PasskeyList organizationSlug="acme" view={{ observed: true, approveFrom: null, canAsk: true, passkeys: [{ ...passkey, servers: [
    { server: "web-1", approval: { by: "server" } },
    { server: "web-2", approval: { by: "device", code: "dddddddddd" } },
  ] }], devices: [] }} />);
  expect(screen.getByText("Trusted on every server")).toBeDefined();
  expect(screen.queryByText(/ployz device approve/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Ask to be trusted" })).toBeNull();
});
