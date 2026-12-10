// @vitest-environment jsdom
import { generateKeyPairSync } from "node:crypto";
import type { Signed } from "@ployz/sdk";
import { passkeyCode } from "@ployz/sdk/authority";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as members from "#/modules/organization/members.queries";
import * as browserSession from "#/modules/passkeys/browser-session";
import { approved } from "#/modules/passkeys/browser-session.test-fixture";
import * as passkeyFunctions from "#/modules/passkeys/passkeys.functions";
import type { TrustAsksView } from "#/modules/passkeys/passkeys.queries";
import { TrustAsksSection } from "./trust-asks-section";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const REFUSED = "This Server refused the key change: the passkey is not approved on this Machine";

const DEFAULT_APPROVERS: TrustAsksView["approvers"] = [{ credentialId: "b3duZXI", code: "aaaaaaaaaa" }];

function linusAsks(approvers: TrustAsksView["approvers"] = DEFAULT_APPROVERS): TrustAsksView {
  const jwk = generateKeyPairSync("ec", { namedCurve: "P-256" }).publicKey.export({ format: "jwk" });
  const key = Buffer.concat([Buffer.of(4), Buffer.from(jwk.x ?? "", "base64url"), Buffer.from(jwk.y ?? "", "base64url")]).toString("base64url");
  const code = passkeyCode({ algorithm: "es256", key });
  return {
    asks: [{
      userId: "linus", name: "Linus", code, checkCode: "q3x7m-fk2pa-b4c5d-e6f7g", askedAt: "2026-11-07T09:00:00.000Z",
      passkey: { credential_id: "Y3JlZGVudGlhbA", public_key: { algorithm: "es256", key }, account: "linus@example.com", relying_party: { id: "localhost", origin: "http://localhost" } },
      servers: [{ server: "machine-1", approval: null }],
    }],
    terms: { cluster: Buffer.alloc(32, 7).toString("base64"), members: [] },
    approvers,
  };
}

async function renderSection(asks: TrustAsksView = linusAsks()) {
  vi.spyOn(members, "useMemberGate").mockReturnValue({ allowed: true, reason: undefined });
  vi.spyOn(passkeyFunctions, "trustAsksServerFn").mockResolvedValue(asks);
  vi.spyOn(passkeyFunctions, "listPasskeysServerFn").mockResolvedValue({ observed: true, approveFrom: null, canAsk: false, passkeys: [], devices: [] });
  const root = createRootRoute({ component: () => <TrustAsksSection organizationSlug="acme" /> });
  const router = createRouter({ routeTree: root, history: createMemoryHistory({ initialEntries: ["/"] }) });
  await router.load();
  render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}><RouterProvider router={router} /></QueryClientProvider>);
}

async function renderRefusingServer() {
  const step: Signed = { body: "{}", signatures: [] };
  const signs = vi.spyOn(browserSession, "approve").mockImplementation(async () => approved(step));
  vi.spyOn(passkeyFunctions, "trustMemberPasskeyServerFn")
    .mockResolvedValue({ trusted: [], refused: [{ server: "machine-1", reason: REFUSED }], done: false, waiting: [] });
  await renderSection();
  fireEvent.click(await screen.findByRole("button", { name: "Trust" }));
  const dialog = await screen.findByRole("alertdialog");
  const confirm = () => fireEvent.click(within(dialog).getByRole("button", { name: "Trust" }));
  return { dialog, signs, confirm };
}

it("disables Trust and says why when no server trusts any of the viewer's passkeys", async () => {
  await renderSection(linusAsks([]));
  expect(await screen.findByText("Your servers don't trust any of your passkeys yet.")).toBeDefined();
  expect(screen.getByRole("button", { name: "Trust" }).hasAttribute("disabled")).toBe(true);
});

it("limits WebAuthn signing to the viewer's trusted passkeys when trusting an ask", async () => {
  const approvers = [{ credentialId: "b3duZXI", code: "aaaaaaaaaa" }];
  const step: Signed = { body: "{}", signatures: [] };
  const signs = vi.spyOn(browserSession, "approve").mockImplementation(async () => approved(step));
  vi.spyOn(passkeyFunctions, "trustMemberPasskeyServerFn")
    .mockResolvedValue({ trusted: ["machine-1"], refused: [], done: true, waiting: [] });
  await renderSection(linusAsks(approvers));
  fireEvent.click(await screen.findByRole("button", { name: "Trust" }));
  const dialog = await screen.findByRole("alertdialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Trust" }));
  await waitFor(() => expect(signs).toHaveBeenCalledWith(expect.objectContaining({ passkeys: approvers })));
});

it("points at Security when a Server refuses because your own passkey isn't trusted there", async () => {
  const { dialog, confirm } = await renderRefusingServer();
  confirm();
  await within(dialog).findByRole("alert");
  expect(within(dialog).getByRole("link", { name: "Open Security" })).toBeDefined();
});

it("asks your passkey again on the next try after a Server refused the approval", async () => {
  const { dialog, signs, confirm } = await renderRefusingServer();
  confirm();
  await within(dialog).findByRole("alert");
  await waitFor(() => expect(within(dialog).getByRole("button", { name: "Trust" }).hasAttribute("disabled")).toBe(false));
  confirm();
  await waitFor(() => expect(passkeyFunctions.trustMemberPasskeyServerFn).toHaveBeenCalledTimes(2));
  expect(signs).toHaveBeenCalledTimes(2);
});
