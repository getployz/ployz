// @vitest-environment jsdom

import type { ContainerObservation, Patch, ServiceId } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { Fleet, readNamespace } from "./live-cluster";
import { LiveClusterContext, useLiveNamespace } from "./live-cluster-provider";
import { liveNamespaceQuery } from "./live-cluster.queries";
import { ranStagingQueryOptions, stagingQueryOptions } from "./staging.queries";
import { useStaging } from "./use-staging";

const stageDraftEdit = vi.hoisted(() => vi.fn());
vi.mock("#/modules/drafts/drafts.functions", () => ({ stageDraftEditServerFn: stageDraftEdit, stageGithubServiceServerFn: vi.fn() }));

const NAMESPACE = "shop--prod";
const WEB = "a".repeat(32) as ServiceId;

function Staged() {
  return <p>{Object.keys(useStaging(NAMESPACE).patch.services ?? {}).length} staged</p>;
}

/** Two readers, one inside the other, as the canvas and its bar are. */
function Page() {
  useStaging(NAMESPACE);
  return <Staged />;
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("keeps the page up while Cloud still holds a change the Servers already run", async () => {
  const running = { ...containerFixture("1".repeat(32), "c".repeat(64)), namespace: NAMESPACE, runtime: { state: "running", health: "not_configured" }, resolved_spec: {
    service_id: WEB, name: "web", mode: { mode: "replicated", replicas: 1 }, container: { image: "nginx:2", pull_policy: "missing" },
  } } as ContainerObservation;
  const machine = { call: async (command: string) => command === "list_containers" ? { containers: [running] } : {} } as Machine;
  const fleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, machine, problem: null }], null);
  const patch: Patch = { namespace: NAMESPACE, services: { [WEB]: { edit: { name: "web", edits: [{ image: { from: "nginx:1", to: "nginx:2" } }] } } } };
  const staging = { namespace: NAMESPACE, patch, sources: {}, revision: 3, updatedAt: null, author: null, problem: null, handed: [] };
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(liveNamespaceQuery(fleet, NAMESPACE).queryKey, await readNamespace(fleet, NAMESPACE));
  client.setQueryData(stagingQueryOptions("ada", NAMESPACE).queryKey, staging);
  client.setQueryData(ranStagingQueryOptions("ada", NAMESPACE, 3, patch).queryKey, { ...staging });
  // Each cache write lands at a later time, as it does in a page that takes a while to draw.
  let now = Date.now();
  vi.spyOn(Date, "now").mockImplementation(() => now += 1);
  render(
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <Page />
      </LiveClusterContext.Provider>
    </QueryClientProvider>,
  );
  expect(await screen.findByText("0 staged")).toBeTruthy();
});

it("reads the Servers again once a change is staged, so the next deploy is signed over the last one", async () => {
  let image = "nginx:1";
  const running = () => ({ ...containerFixture("1".repeat(32), "c".repeat(64)), namespace: NAMESPACE, runtime: { state: "running", health: "not_configured" }, resolved_spec: {
    service_id: WEB, name: "web", mode: { mode: "replicated", replicas: 1 }, container: { image, pull_policy: "missing" },
  } }) as ContainerObservation;
  const machine = { call: async (command: string) => command === "list_containers" ? { containers: [running()] } : {} } as Machine;
  const fleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, machine, problem: null }], null);
  const staging = { namespace: NAMESPACE, patch: { namespace: NAMESPACE }, sources: {}, revision: 3, updatedAt: null, author: null, problem: null, handed: [] };
  stageDraftEdit.mockResolvedValue({ ...staging, revision: 4 });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(liveNamespaceQuery(fleet, NAMESPACE).queryKey, await readNamespace(fleet, NAMESPACE));
  client.setQueryData(stagingQueryOptions("ada", NAMESPACE).queryKey, staging);
  function Inspector() {
    const { stage } = useStaging(NAMESPACE);
    return <button onClick={() => stage.mutate([])}>{useLiveNamespace(NAMESPACE).data?.installed[0]?.container.image}</button>;
  }
  render(
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <Inspector />
      </LiveClusterContext.Provider>
    </QueryClientProvider>,
  );
  const button = await screen.findByText("nginx:1");
  image = "nginx:2";
  fireEvent.click(button);
  expect(await screen.findByText("nginx:2")).toBeTruthy();
});
