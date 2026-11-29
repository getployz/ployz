// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, renderHook } from "@testing-library/react";
import type { ClientSealedValue } from "@ployz/sdk";
import * as authority from "@ployz/sdk/authority";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import * as functions from "#/modules/sealing/sealing.functions";
import { sealingQueryOptions } from "#/modules/sealing/sealing.queries";
import { SealError } from "#/modules/sealing/seal-error";
import { useSealing } from "./use-sealing";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const target = { environment: "0e7c2f3a-5b1d-4c8e-9f60-1a2b3c4d5e6f", service: "7d4e9a12-3c5b-4f6e-8a90-b1c2d3e4f5a6" };
const item = { key: "API_TOKEN", value: "tok_live_123456", target };

/** A Cluster's Sealing Key: any 32 bytes are an X25519 public key. */
const sealingKey = () => btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(32))));

type Read = Awaited<ReturnType<typeof functions.readSealingFn>>;

/** A tab that has `cached` (or nothing yet), over a Cloud that now answers `fresh`. */
function setup(cached: Read | undefined, fresh: () => Promise<Read>) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  if (cached) queryClient.setQueryData(sealingQueryOptions("acme").queryKey, cached);
  const read = vi.spyOn(functions, "readSealingFn").mockImplementation(fresh);
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  return { read, sealing: renderHook(() => useSealing("acme"), { wrapper }).result.current };
}

it("seals with the key a fresh read returns, never the cached one", async () => {
  const [a, b] = [sealingKey(), sealingKey()];
  const test = setup({ organizationId: "org_cached", sealing: { state: "ready", publicKey: a } }, async () => ({ organizationId: "org_fresh", sealing: { state: "ready", publicKey: b } }));
  const seal = vi.spyOn(authority, "sealValue");

  expect(test.sealing.state).toBe("ready");
  const [sealed] = await test.sealing.prepare([item]);

  expect(test.read).toHaveBeenCalledTimes(1);
  // SAFETY: a ready read seals every item.
  const value = sealed as ClientSealedValue;
  expect(value).toMatchObject({ sealedFor: target.environment, value: { scope: { service: target.service }, key: "API_TOKEN" } });
  expect(JSON.stringify(value)).not.toContain(item.value);
  expect(seal).toHaveBeenCalledWith(b, { organization: "org_fresh", ...target }, item.key, item.value);
});

it("reads afresh before any read lands, and shows no state until one does", async () => {
  const publicKey = sealingKey();
  const test = setup(undefined, async () => ({ organizationId: "org_fresh", sealing: { state: "ready", publicKey } }));

  expect(test.sealing.state).toBeUndefined();
  expect(await test.sealing.prepare([item])).toMatchObject([{ sealedFor: target.environment }]);
});

it("rejects without the value when there is no server or the read fails", async () => {
  const publicKey = sealingKey();
  const noServer = setup({ organizationId: "org", sealing: { state: "ready", publicKey } }, async () => ({ organizationId: "org", sealing: { state: "no_server" } }));
  await expect(noServer.sealing.prepare([item])).rejects.toEqual(new SealError("Add a server to set sealed values."));

  cleanup();
  vi.restoreAllMocks();
  const failed = setup({ organizationId: "org", sealing: { state: "no_server" } }, async () => { throw new Error(`boom ${item.value}`); });
  await expect(failed.sealing.prepare([item])).rejects.toEqual(new SealError("Couldn't save this sealed value, so nothing was saved. Try again."));
});

it("refuses a value the browser can't seal", async () => {
  const publicKey = sealingKey();
  const test = setup(undefined, async () => ({ organizationId: "org", sealing: { state: "ready", publicKey } }));

  await expect(test.sealing.prepare([{ ...item, key: "PORT", value: "8080" }])).rejects.toEqual(new SealError("PORT can't be sealed: Ployz reads it to route traffic."));
});
