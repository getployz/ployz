// @vitest-environment jsdom

import type { ContainerObservation, ServiceId, Signed } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { Fleet } from "../live-cluster";
import * as functions from "#/modules/drafts/drafts.functions";
import { LiveClusterContext } from "../live-cluster-provider";
import { stagingQueryOptions } from "../staging.queries";
import { HistoryPage } from "./history-page";

const NAMESPACE = "shop--prod";
const WEB = "a".repeat(32) as ServiceId;
const build = (digit: string) => `ployz-build/web@sha256:${digit.repeat(64)}`;
const copyOf = (digit: string) => {
  const copy = containerFixture("1".repeat(32), WEB.repeat(2));
  return { ...copy, namespace: NAMESPACE, resolved_spec: {
    ...copy.resolved_spec, service_id: WEB, name: "web", mode: { mode: "replicated", replicas: 1 }, container: { ...copy.resolved_spec.container, image: build(digit) },
  } } as ContainerObservation;
};
/** What a Server keeps of the push of commit `digit`, which it ran at `at`. */
const push = (digit: string, at: number) => ({ digest: `sha256:${digit.repeat(64)}`, spec: copyOf(digit).resolved_spec, signed: new Array<Signed>(), commit: digit.repeat(40) as string | undefined, kept_at: at });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("lists what the last pushes ran by commit, from every Server, and rolls back to one whose build is still held", async () => {
  const server = (id: string, copies: ContainerObservation[], versions: ReturnType<typeof push>[], builds: string[]) => ({
    id: id.repeat(32), name: `web-${id}`, region: null, problem: null, machine: { call: async (command: string) => {
      switch (command) {
        case "list_containers": return { containers: copies };
        case "list_service_versions": return { versions };
        case "list_images": return { images: [{ repo_tags: builds.map((digit) => `ployz-build/web:ployz-sha256-${digit.repeat(64)}`) }] };
        case "list_deploy_history": return { deploys: versions.map(({ digest, kept_at }) => ({ at: kept_at, digest, outcome: { outcome: "started", container_id: "c".repeat(64) } })) };
        default: return {};
      }
    } } as Machine,
  });
  // The one copy ran on web-1 until the newest push put it on web-2, which ran push 2 later without its commit or signature.
  const signedAt = Date.UTC(2026, 0, 2);
  const signed = [{ body: JSON.stringify({ signed_at: signedAt }), signatures: [] }];
  const fleet = new Fleet([
    server("1", [], [{ ...push("2", 1.5), signed }, push("1", 1)], ["2"]),
    server("2", [copyOf("3")], [push("3", 3), { ...push("2", 2), commit: undefined }], ["3"]),
  ], null);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(stagingQueryOptions("ada", NAMESPACE).queryKey, {
    namespace: NAMESPACE, sources: {}, revision: 0, updatedAt: null, author: null, problem: null, handed: [], landing: [], patch: { namespace: NAMESPACE },
  });
  const stage = vi.spyOn(functions, "stageDraftEditServerFn").mockReturnValue(new Promise(() => {}));
  const router = createRouter({
    routeTree: createRootRoute({ component: () => <HistoryPage place={{ organizationSlug: "ada", projectSlug: "shop", environmentSlug: "prod" }} namespace={NAMESPACE} /> }),
    history: createMemoryHistory(),
  });
  render(
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <RouterProvider router={router as never} />
      </LiveClusterContext.Provider>
    </QueryClientProvider>,
  );

  const newest = (await screen.findByText("3333333")).closest("li");
  const rows = within(newest?.parentElement as HTMLElement).getAllByRole("listitem");
  expect(rows.map((row) => [/^\d{7}/u.exec(row.textContent ?? "")?.[0], within(row).queryByText("Running") !== null, within(row).queryByRole("button") !== null])).toEqual([
    ["3333333", true, false], ["2222222", false, true], ["1111111", false, false],
  ]);
  expect(rows[1]?.textContent).toContain(new Date(signedAt).toLocaleString());
  fireEvent.click(screen.getByRole("button", { name: "Roll back to this" }));
  await waitFor(() => expect(JSON.stringify(stage.mock.calls)).toContain(build("2")));
});
