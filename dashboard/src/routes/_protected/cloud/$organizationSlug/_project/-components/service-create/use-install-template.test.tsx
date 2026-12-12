// @vitest-environment jsdom
import { typedSecrets } from "#/modules/sealing/typed-secrets";
import { act, cleanup, renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import type { ClientSealedValue, ConfigCommand, ConfigWritten, TemplatePlanView, TemplateSpec } from "@ployz/sdk";
import { toast } from "sonner";
import { afterEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import * as collections from "#/collections/collections";
import * as scopes from "#/collections/use-collection-scope";
import * as canvasGroupFns from "#/modules/canvas/canvas-groups.functions";
import * as functions from "#/modules/config-store/store.functions";
import * as madeSecretMod from "#/modules/sealing/made-secret";
import * as sealingMod from "#/modules/sealing/use-sealing";
import * as placementMod from "../../$projectSlug/$environmentSlug/-components/canvas/useCanvasPositionMutation";
import { useInstallTemplate } from "./use-install-template";

const ENV_ID = "00000000-0000-4000-8000-000000000010";
const N8N_ID = "00000000-0000-4000-8000-000000000011";
const PG_ID = "00000000-0000-4000-8000-000000000012";
const VOL_ID = "00000000-0000-4000-8000-000000000013";

const N8N_SPEC: TemplateSpec = {
  id: "n8n",
  version: 1,
  name: "n8n",
  description: "Workflow automation.",
  category: "automation",
  icon: "n8n",
  services: [
    { key: "n8n", source: { kind: "image", image: "docker.io/n8nio/n8n:1.123.32" }, public: { port: 5678 }, env: {} },
    { key: "postgres", source: { kind: "image", image: "postgres:18" }, env: {} },
  ],
  groups: [{ name: "n8n", members: ["n8n", "postgres"] }],
};

function makePlan(overrides: Partial<TemplatePlanView> = {}): TemplatePlanView {
  return {
    environment: { id: ENV_ID, project: "shop", name: "production", revision: 1 },
    batch: {
      environment: { project: "shop", environment: "production" },
      expect: null,
      commands: [
        { command: "create_service", id: N8N_ID, environment: { project: "shop", environment: "production" }, name: "n8n", image: "docker.io/n8nio/n8n:1.123.32" },
        { command: "create_service", id: PG_ID, environment: { project: "shop", environment: "production" }, name: "n8n-postgres", image: "postgres:18" },
        {
          command: "create_volume",
          id: VOL_ID,
          environment: { project: "shop", environment: "production" },
          name: "n8n-postgres-data",
          storage: { kind: "provisioned", maximumBytes: 10_000_000_000 },
          mounts: [{ service: "n8n-postgres", path: "/var/lib/postgresql/data" }],
          shared_writes: false,
          storage_locked: false,
        },
        {
          command: "edit",
          environment: { project: "shop", environment: "production" },
          expect: null,
          changes: [
            { op: "patch", path: "n8n", value: { env: { PORT: "5678" } } },
            { op: "patch", path: "n8n-postgres", value: { env: { POSTGRES_USER: { value: "postgres", exported: true } } } },
          ],
        },
      ],
    },
    secretSlots: [
      { serviceId: N8N_ID, serviceName: "n8n", envKey: "N8N_ENCRYPTION_KEY", kind: { kind: "generated", generator: "${{ secret(64, \"0-9a-f\") }}" }, exported: false },
      { serviceId: PG_ID, serviceName: "n8n-postgres", envKey: "POSTGRES_PASSWORD", kind: { kind: "generated", generator: "${{ secret(32, \"a-zA-Z\") }}" }, exported: true },
      { serviceId: N8N_ID, serviceName: "n8n", envKey: "API_TOKEN", kind: { kind: "user_input", inputKey: "API_TOKEN" }, exported: false },
    ],
    groups: [{ name: "n8n", serviceIds: [N8N_ID, PG_ID], volumeIds: [VOL_ID], configIds: [] }],
    postBatchDomains: [],
    missingSecrets: [],
    services: { n8n: "n8n", postgres: "n8n-postgres" },
    volumes: { "postgres-data": "n8n-postgres-data" },
    configs: {},
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function mockCanvasCollections() {
  const groupUpsert = vi.fn(async () => {});
  const groupDelete = vi.fn(async () => {});
  const posUpsert = vi.fn(async () => {});
  const posDelete = vi.fn(async () => {});
  vi.spyOn(collections, "getCanvasGroupsCollection").mockReturnValue(
    asTestDouble<ReturnType<typeof collections.getCanvasGroupsCollection>>()({
      utils: { writeUpsert: groupUpsert, writeDelete: groupDelete },
    }),
  );
  vi.spyOn(collections, "getCanvasPositionsCollection").mockReturnValue(
    asTestDouble<ReturnType<typeof collections.getCanvasPositionsCollection>>()({
      utils: { writeUpsert: posUpsert, writeDelete: posDelete },
    }),
  );
  return { groupUpsert, groupDelete, posUpsert, posDelete };
}

describe("useInstallTemplate", () => {
  it("stages in one CanvasGroupNode, upserts local collections, seals all secrets in one sealer() call with zero plaintext in template_plan, and runs post-batch custom AddDomain", async () => {
    const queryClient = new QueryClient();
    const scope = { queryClient, sessionId: "session", userId: "user" };
    vi.spyOn(scopes, "useCollectionScope").mockReturnValue(scope);
    vi.spyOn(placementMod, "usePlaceNewNode").mockReturnValue(vi.fn());
    const { groupUpsert, posUpsert } = mockCanvasCollections();

    const plan = makePlan({
      postBatchDomains: [{
        environment: { project: "shop", environment: "production" },
        service: "n8n",
        hostname: "n8n.example.com",
        port: 5678,
      }],
    });
    const readQueries: unknown[] = [];
    vi.spyOn(functions, "readStoreViewServerFn").mockImplementation(async ({ data }) => {
      readQueries.push(data.query);
      return { ok: true, value: { view: "template_plan", ...plan } };
    });

    const writtenCommands: ConfigCommand[] = [];
    vi.spyOn(functions, "writeStoreServerFn").mockImplementation(async ({ data }) => {
      writtenCommands.push(data.command);
      return { ok: true, value: { written: "batch", results: [] } as ConfigWritten };
    });

    const now = new Date();
    const createGroupSpy = vi.fn().mockImplementation(async ({ data }: { data: { id: string } }) => ({
      data: {
        group: { id: data.id, organizationId: "org", environmentId: ENV_ID, name: "n8n", parentGroupId: null, color: "slate", collapsed: false, createdAt: now, updatedAt: now },
        position: { id: "pos-grp", organizationId: "org", environmentId: ENV_ID, resourceType: "group", resourceId: data.id, x: 100, y: 200, groupId: null, createdAt: now, updatedAt: now },
        members: [
          { id: "pos-1", organizationId: "org", environmentId: ENV_ID, resourceType: "service", resourceId: N8N_ID, x: 120, y: 240, groupId: data.id, createdAt: now, updatedAt: now },
        ],
        childGroups: [],
      },
      txid: 1,
    }));
    const removeGroupSpy = vi.fn().mockResolvedValue({ data: { removed: true, childGroups: [], positions: [] }, txid: 2 });
    vi.spyOn(canvasGroupFns, "createCanvasGroupServerFn").mockImplementation(createGroupSpy as never);
    vi.spyOn(canvasGroupFns, "removeCanvasGroupServerFn").mockImplementation(removeGroupSpy as never);

    const sealFn = vi.fn(async ({ key, target }: sealingMod.SealItem): Promise<ClientSealedValue> => ({
      sealedFor: target.environment,
      value: asTestDouble<ClientSealedValue["value"]>()({ v: 1, recipient: "pk", ciphertext: `cipher:${target.service}:${key}` }),
    }));
    const sealerInstance: sealingMod.Sealer = Object.assign(
      (item: sealingMod.SealItem) => sealFn(item),
      { publicKey: "pk" },
    );
    const sealerSpy = vi.fn(async () => sealerInstance);
    vi.spyOn(sealingMod, "useSealing").mockReturnValue({ state: "ready", prepare: vi.fn(), sealer: sealerSpy, sealerOnceServer: sealerSpy });
    vi.spyOn(madeSecretMod, "madeSecret").mockResolvedValue({ value: "generated-random-value" });

    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
    const { result } = renderHook(() => useInstallTemplate("acme"), { wrapper });

    await act(async () => {
      const created = await result.current({
        template: N8N_SPEC,
        target: { store: { project: "shop", environment: "production" }, environmentId: ENV_ID, position: { x: 100, y: 200 } },
        secretInputs: { API_TOKEN: "my-top-secret" },
        domains: { n8n: { kind: "custom", hostname: "n8n.example.com" } },
      });
      await created.persisted;
    });

    // Zero plaintext secret sent to template_plan; only its key in secretInputsProvided.
    expect(readQueries).toHaveLength(1);
    expect(JSON.stringify(readQueries[0])).not.toContain("my-top-secret");
    expect(readQueries[0]).toMatchObject({ query: "template_plan", secretInputsProvided: ["API_TOKEN"] });

    // Single sealer() call regardless of secret slot count.
    expect(sealerSpy).toHaveBeenCalledTimes(1);
    expect(sealFn).toHaveBeenCalledTimes(3);

    // Canvas group created with pre-minted member IDs, upserted locally, and never rolled back.
    expect(createGroupSpy).toHaveBeenCalledTimes(1);
    expect(groupUpsert).toHaveBeenCalledTimes(1);
    expect(posUpsert).toHaveBeenCalledTimes(1);
    expect(removeGroupSpy).not.toHaveBeenCalled();

    // Batch followed by top-level AddDomain for custom hostname.
    expect(writtenCommands.map((cmd) => cmd.command)).toEqual(["batch", "add_domain"]);
    expect(writtenCommands[1]).toMatchObject({ command: "add_domain", service: "n8n", hostname: "n8n.example.com" });

    // Batch carries sealed ciphertexts (never plaintext) and generated + replace: true for generated slots.
    const serializedBatch = JSON.stringify(writtenCommands[0]);
    expect(serializedBatch).not.toContain("my-top-secret");
    expect(serializedBatch).not.toContain("generated-random-value");
    expect(serializedBatch).toContain(`"ciphertext":"cipher:${N8N_ID}:N8N_ENCRYPTION_KEY"`);
    expect(serializedBatch).toContain(`"replace":true`);
    expect(serializedBatch).toContain(`"ciphertext":"cipher:${N8N_ID}:API_TOKEN"`);
  });

  it.each([
    { name: "generated secrets go unsealed for the Store to keep Pending", typed: false },
    { name: "a typed secret input waits for its value in this tab, never in the Store", typed: true },
  ])("with no Server yet: $name", async ({ typed }) => {
    const queryClient = new QueryClient();
    vi.spyOn(scopes, "useCollectionScope").mockReturnValue({ queryClient, sessionId: "session", userId: "user" });
    vi.spyOn(placementMod, "usePlaceNewNode").mockReturnValue(vi.fn());
    mockCanvasCollections();
    vi.spyOn(toast, "error").mockImplementation(() => "");
    const all = makePlan().secretSlots;
    const plan = makePlan({ secretSlots: typed ? all : all.filter((slot) => slot.kind.kind === "generated") });
    vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: { view: "template_plan", ...plan } });
    const written: ConfigCommand[] = [];
    vi.spyOn(functions, "writeStoreServerFn").mockImplementation(async ({ data }) => {
      written.push(data.command);
      return { ok: true, value: { written: "batch", results: [] } as ConfigWritten };
    });
    const now = new Date();
    vi.spyOn(canvasGroupFns, "createCanvasGroupServerFn").mockImplementation((async ({ data }: { data: { id: string } }) => ({
      data: {
        group: { id: data.id, organizationId: "org", environmentId: ENV_ID, name: "n8n", parentGroupId: null, color: "slate", collapsed: false, createdAt: now, updatedAt: now },
        position: null, members: [], childGroups: [],
      },
      txid: 1,
    })) as never);
    vi.spyOn(canvasGroupFns, "removeCanvasGroupServerFn").mockResolvedValue({ data: { removed: true, childGroups: [], positions: [] }, txid: 2 } as never);
    const made = vi.spyOn(madeSecretMod, "madeSecret");
    vi.spyOn(sealingMod, "useSealing").mockReturnValue({
      state: "no_server", prepare: vi.fn(), sealer: vi.fn(), sealerOnceServer: vi.fn(async () => null),
    });

    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
    const { result } = renderHook(() => useInstallTemplate("acme"), { wrapper });
    await act(async () => {
      const created = await result.current({
        template: N8N_SPEC,
        target: { store: { project: "shop", environment: "production" }, environmentId: ENV_ID, position: { x: 0, y: 0 } },
        secretInputs: { API_TOKEN: "my-top-secret" },
      });
      await created.persisted;
    });

    expect(made).not.toHaveBeenCalled();
    expect(JSON.stringify(written)).not.toContain("my-top-secret");
    if (typed) {
      expect(JSON.stringify(written)).toMatch(/"secret":\{"awaitInput":"[0-9a-f-]{36}:API_TOKEN"\}/u);
      expect(typedSecrets.get(ENV_ID, "n8n", "API_TOKEN")).toBe("my-top-secret");
    } else expect(written).toMatchObject([{ command: "batch", commands: plan.batch.commands }]);
  });

  it("rolls back the created CanvasGroupNode and local collections when Batch is refused, honoring showRefusalInline", async () => {
    const queryClient = new QueryClient();
    const scope = { queryClient, sessionId: "session", userId: "user" };
    vi.spyOn(scopes, "useCollectionScope").mockReturnValue(scope);
    vi.spyOn(placementMod, "usePlaceNewNode").mockReturnValue(vi.fn());
    const { groupDelete, posDelete } = mockCanvasCollections();
    const toastError = vi.spyOn(toast, "error").mockImplementation(() => "");

    const plan = makePlan({ secretSlots: [] });
    vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: { view: "template_plan", ...plan } });
    vi.spyOn(functions, "writeStoreServerFn").mockResolvedValue({
      ok: false,
      refusal: { code: "conflict", message: "n8n already exists.", details: null },
    });

    const now = new Date();
    const createGroupSpy = vi.fn().mockImplementation(async ({ data }: { data: { id: string } }) => ({
      data: {
        group: { id: data.id, organizationId: "org", environmentId: ENV_ID, name: "n8n", parentGroupId: null, color: "slate", collapsed: false, createdAt: now, updatedAt: now },
        position: null,
        members: [],
        childGroups: [],
      },
      txid: 1,
    }));
    const removeGroupSpy = vi.fn().mockResolvedValue({ data: { removed: true, childGroups: [], positions: [] }, txid: 2 });
    vi.spyOn(canvasGroupFns, "createCanvasGroupServerFn").mockImplementation(createGroupSpy as never);
    vi.spyOn(canvasGroupFns, "removeCanvasGroupServerFn").mockImplementation(removeGroupSpy as never);
    vi.spyOn(sealingMod, "useSealing").mockReturnValue({ state: "ready", prepare: vi.fn(), sealer: vi.fn(), sealerOnceServer: vi.fn() });

    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
    const { result } = renderHook(() => useInstallTemplate("acme"), { wrapper });

    await act(async () => {
      const created = await result.current({
        template: N8N_SPEC,
        target: { store: { project: "shop", environment: "production" }, environmentId: ENV_ID, position: { x: 0, y: 0 } },
        showRefusalInline: true,
      });
      await expect(created.persisted).rejects.toThrow("n8n already exists.");
    });

    expect(createGroupSpy).toHaveBeenCalledTimes(1);
    expect(removeGroupSpy).toHaveBeenCalledTimes(1);
    expect(groupDelete).toHaveBeenCalledTimes(1);
    expect(posDelete).toHaveBeenCalledTimes(1);
    expect(toastError).not.toHaveBeenCalled();
    const createdCall = createGroupSpy.mock.calls[0]?.[0] as { data: { id: string } } | undefined;
    const removedCall = removeGroupSpy.mock.calls[0]?.[0] as { data: { groupId: string } } | undefined;
    expect(createdCall?.data.id).toBeTruthy();
    expect(removedCall?.data.groupId).toBe(createdCall?.data.id);
  });

  it("keeps the staged template and tries remaining domains when a post-batch custom domain is refused", async () => {
    const queryClient = new QueryClient();
    const scope = { queryClient, sessionId: "session", userId: "user" };
    vi.spyOn(scopes, "useCollectionScope").mockReturnValue(scope);
    vi.spyOn(placementMod, "usePlaceNewNode").mockReturnValue(vi.fn());
    mockCanvasCollections();
    const toastError = vi.spyOn(toast, "error").mockImplementation(() => "");

    const plan = makePlan({
      secretSlots: [],
      postBatchDomains: [
        { environment: { project: "shop", environment: "production" }, service: "n8n", hostname: "taken.example.com", port: 5678 },
        { environment: { project: "shop", environment: "production" }, service: "n8n", hostname: "second.example.com", port: 5678 },
      ],
    });
    vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: { view: "template_plan", ...plan } });
    const attempted: string[] = [];
    vi.spyOn(functions, "writeStoreServerFn").mockImplementation(async ({ data }) => {
      if (data.command.command === "batch") {
        return { ok: true, value: { written: "batch", results: [] } as ConfigWritten };
      }
      if (data.command.command === "add_domain") {
        attempted.push(data.command.hostname ?? "");
        if (data.command.hostname === "taken.example.com") {
          return { ok: false, refusal: { code: "conflict", message: "taken.example.com is already in use.", details: null } };
        }
        return { ok: true, value: { written: "batch", results: [] } as ConfigWritten };
      }
      throw new Error(`Unexpected command ${data.command.command}`);
    });

    const now = new Date();
    const createGroupSpy = vi.fn().mockImplementation(async ({ data }: { data: { id: string } }) => ({
      data: {
        group: { id: data.id, organizationId: "org", environmentId: ENV_ID, name: "n8n", parentGroupId: null, color: "slate", collapsed: false, createdAt: now, updatedAt: now },
        position: null,
        members: [],
        childGroups: [],
      },
      txid: 1,
    }));
    const removeGroupSpy = vi.fn();
    vi.spyOn(canvasGroupFns, "createCanvasGroupServerFn").mockImplementation(createGroupSpy as never);
    vi.spyOn(canvasGroupFns, "removeCanvasGroupServerFn").mockImplementation(removeGroupSpy as never);
    vi.spyOn(sealingMod, "useSealing").mockReturnValue({ state: "ready", prepare: vi.fn(), sealer: vi.fn(), sealerOnceServer: vi.fn() });

    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    );
    const { result } = renderHook(() => useInstallTemplate("acme"), { wrapper });

    await act(async () => {
      const created = await result.current({
        template: N8N_SPEC,
        target: { store: { project: "shop", environment: "production" }, environmentId: ENV_ID, position: { x: 0, y: 0 } },
      });
      await expect(created.persisted).resolves.toMatchObject({ written: "batch" });
    });

    expect(attempted).toEqual(["taken.example.com", "second.example.com"]);
    expect(removeGroupSpy).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledTimes(1);
    expect(toastError.mock.calls[0]?.[0]).toContain("Template staged, but taken.example.com");
  });
});
