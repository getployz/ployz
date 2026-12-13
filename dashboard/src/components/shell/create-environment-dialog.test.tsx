// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ConfigCommand, EnvironmentCreated } from "@ployz/sdk";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import * as scopes from "#/collections/use-collection-scope";
import * as functions from "#/modules/config-store/store.functions";
import * as regionHooks from "#/modules/machines/server-regions.hooks";
import { CreateEnvironmentDialog } from "./create-environment-dialog";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

async function open(servers: ReturnType<typeof regionHooks.useNewEnvironmentRegion>, copy: Partial<EnvironmentCreated> = {}) {
  const queryClient = new QueryClient();
  vi.spyOn(scopes, "useCollectionScope").mockReturnValue({ queryClient, sessionId: "session", userId: "user" });
  vi.spyOn(regionHooks, "useNewEnvironmentRegion").mockReturnValue(servers);
  const commands: ConfigCommand[] = [];
  vi.spyOn(functions, "writeStoreServerFn").mockImplementation(async ({ data }) => {
    commands.push(data.command);
    return { ok: true, value: { written: "environment", environment: { id: "e", name: "staging" }, ...copy } } as never;
  });
  const root = createRootRoute();
  const router = createRouter({
    routeTree: root.addChildren([
      createRoute({ getParentRoute: () => root, path: "/", component: () => <CreateEnvironmentDialog onOpenChange={vi.fn()} organizationSlug="acme" projectSlug="shop" environments={["production", "dev"]} from="production" /> }),
    ]),
    history: createMemoryHistory({ initialEntries: ["/"] }),
  });
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  fireEvent.change(await screen.findByRole("textbox", { name: "Name" }), { target: { value: "staging" } });
  return commands;
}

const add = () => screen.getByRole<HTMLButtonElement>("button", { name: "Create environment" });
const empty = () => fireEvent.click(screen.getByRole("radio", { name: /^Empty/u }));

it("copies the Environment it opened from, which takes its source's region, and says what came Not set", async () => {
  const success = vi.spyOn(toast, "success").mockImplementation(() => "toast");
  const commands = await open({ settled: false, resolveRegion: async () => "fsn" }, {
    copied_from: "dev", staged: ["api"],
    not_set: [{ service: "api", key: "SECRET_KEY" }, { service: "worker", key: "SECRET_KEY" }, { service: "api", key: "STRIPE_KEY" }],
  });
  fireEvent.click(screen.getByRole("combobox", { name: "Environment to copy" }));
  const dev = await screen.findByRole("option", { name: "dev" });
  fireEvent.pointerEnter(dev, { pointerType: "mouse" });
  fireEvent.pointerMove(dev, { pointerType: "mouse" });
  fireEvent.mouseMove(dev);
  fireEvent.click(dev);
  fireEvent.click(add());
  await waitFor(() => expect(commands).toHaveLength(1));
  expect(commands[0]).toMatchObject({ command: "create_environment", project: "shop", name: "staging", from: "dev" });
  expect(commands[0]).not.toHaveProperty("region");
  await waitFor(() => expect(success).toHaveBeenCalledWith("Staged, not deployed", { description: "2 secrets are Not set: SECRET_KEY and STRIPE_KEY." }));
});

it("starts an Empty Environment in the region of the Cluster's first Server", async () => {
  const commands = await open({ settled: true, resolveRegion: async () => "fsn" });
  empty();
  fireEvent.click(add());
  await waitFor(() => expect(commands[0]).toMatchObject({ command: "create_environment", project: "shop", name: "staging", region: "fsn" }));
});

it("sends no region for a Cluster that pins none", async () => {
  const commands = await open({ settled: true, resolveRegion: async () => null });
  empty();
  fireEvent.click(add());
  await waitFor(() => expect(commands).toHaveLength(1));
  expect(commands[0]).not.toHaveProperty("region");
  expect(commands[0]).not.toHaveProperty("from");
});

it("waits for the Servers to be read rather than make an Empty Environment that could be anywhere", async () => {
  const commands = await open({ settled: false, resolveRegion: async () => null });
  empty();
  expect(add().disabled).toBe(true);
  fireEvent.submit(add().closest("form") as HTMLFormElement);
  await Promise.resolve();
  expect(commands).toEqual([]);
});
