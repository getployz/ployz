// @vitest-environment jsdom

import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { Fleet } from "../live-cluster";
import { LiveClusterContext } from "../live-cluster-provider";
import { pushedServicesQueryOptions } from "../deploy-on-push.queries";
import { ServiceDeployOnPush } from "./deploy-on-push";

const NAMESPACE = "shop--production";
const generation = (number: number, ended: boolean) => ({ templates: {}, rule: { signatures: [], body: JSON.stringify({
  rule: "r1", generation: number, issued_at: number, namespace: NAMESPACE, machines: ["a"], ended, services: [{ name: "web" }, { name: "worker" }],
  source: { repository_id: 42, repository: "acme/web", branch: "main", events: ["push"] },
}) } });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

type Held = ReadonlyArray<ReturnType<typeof generation>>;

/** The Service page on `web-1`, which the rule names, and `web-2`, which it doesn't. Cloud says every tap worked. */
async function turnOff(after: { readonly holder: Held | null; readonly other: Held }, runs = `ployz-build/web@sha256:${"1".repeat(64)}`) {
  let tapped = false;
  const { resolved_spec: spec, ...copy } = containerFixture("1".repeat(32), "a".repeat(64));
  const web = { ...copy, namespace: NAMESPACE, resolved_spec: { ...spec, name: "web", container: { ...spec.container, image: runs } } };
  const server = (before: Held, later: Held | null) => asTestDouble<Machine>()({ call: async (command: string) => {
    if (command === "list_containers") return { containers: [web] };
    if (command === "list_volumes") return { volumes: [] };
    const held = tapped ? later : before;
    if (held === null) throw new Error("no answer");
    return { rules: held };
  } });
  const fleet = new Fleet([
    { id: "a", name: "web-1", region: null, problem: null, machine: server([generation(1, false)], after.holder) },
    { id: "b", name: "web-2", region: null, problem: null, machine: server([], after.other) },
  ], null);
  const tap = { sign: async () => generation(2, true), turnOffServerFn: async () => {
    tapped = true;
    return [];
  } };
  const success = vi.spyOn(toast, "success");
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(organizationStateQueryOptions("ada").queryKey, asTestDouble<never>()({ addFromGithub: true }));
  client.setQueryData(pushedServicesQueryOptions("ada", NAMESPACE, true).queryKey, []);
  render(
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <ServiceDeployOnPush namespace={NAMESPACE} service="web" tap={tap} />
      </LiveClusterContext.Provider>
    </QueryClientProvider>,
  );
  fireEvent.click(await screen.findByRole("button", { name: "Turn off deploy on push from acme/web main" }));
  const dialog = await screen.findByRole("alertdialog");
  expect(dialog.textContent).toContain("This also stops worker");
  fireEvent.click(within(dialog).getByRole("button", { name: "Turn off" }));
  return success;
}

it("says off, drops the branch and offers it again once the Server that deployed it holds the end", async () => {
  const success = await turnOff({ holder: [generation(2, true)], other: [] });
  await waitFor(() => expect(success).toHaveBeenCalledWith("Pushes to acme/web main no longer deploy."));
  await screen.findByRole("button", { name: "Turn on deploy on push from acme/web main" });
  expect(screen.queryByText(/acme\/web/u)).toBeNull();
});

it("offers no branch to a Service added anew under the name that runs an image", async () => {
  const success = await turnOff({ holder: [generation(2, true)], other: [] }, `nginx@sha256:${"1".repeat(64)}`);
  await waitFor(() => expect(success).toHaveBeenCalled());
  await waitFor(() => expect(screen.queryByText("Deploy on push")).toBeNull());
});

it.each([
  ["still deploys, whatever Cloud says", { holder: [generation(1, false)], other: [] }, "web-1 still deploys each push. Try again."],
  ["goes silent and the other never heard of the branch", { holder: null, other: [] }, "web-1 didn't answer, so pushes still deploy there. Turn it off again once it's back."],
  ["deploys a newer yes", { holder: [generation(3, false)], other: [] }, "Someone turned this on again, so it's still on."],
])("never says off while the Server the branch names %s", async (_, after, said) => {
  const success = await turnOff(after);
  expect((await screen.findByRole("alert")).textContent).toBe(said);
  expect(screen.getByText(/^Each push to/u)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Turn on/u })).toBeNull();
  expect(success).not.toHaveBeenCalled();
});
