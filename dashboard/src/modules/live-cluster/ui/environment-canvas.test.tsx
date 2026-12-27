// @vitest-environment jsdom

import type { RequestedServiceSpec } from "@ployz/sdk";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import { act, cleanup, render, screen } from "@testing-library/react";
import { type ReactNode, useState } from "react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { CanvasService, Copy } from "../environment-model";
import { EnvironmentCanvas } from "./environment-canvas";

/** Renders `canvas` on the Environment's own route, whose place each card links from. */
async function open(first: ReactNode) {
  let show = (_: ReactNode) => {};
  function Page() {
    const [canvas, setCanvas] = useState(first);
    show = setCanvas;
    return canvas;
  }
  const root = createRootRoute();
  const inside = createRoute({ getParentRoute: () => root, id: "_protected" });
  const organization = createRoute({ getParentRoute: () => inside, path: "cloud/$organizationSlug" });
  const project = createRoute({ getParentRoute: () => organization, id: "_project" });
  const environment = createRoute({ getParentRoute: () => project, path: "$projectSlug/$environmentSlug", component: Page });
  const routeTree = root.addChildren([inside.addChildren([organization.addChildren([project.addChildren([environment])])])]);
  render(<RouterProvider router={createRouter({ routeTree, history: createMemoryHistory({ initialEntries: ["/cloud/ada/shop/production"] }) }) as never} />);
  await screen.findAllByRole("link", { hidden: true });
  return (next: ReactNode) => act(() => show(next));
}

const copy = (state: string): Copy => ({ machine: "one", state, health: null, stopped: false, unrouted: false });
const service = (key: string, name = key, state = "running"): CanvasService => ({
  key, id: key, name, copies: [copy(state)], source: null, build: null, edits: [], removing: false, isNew: false, mixed: false,
  spec: { name, container: { image: `${name}:1` } } as RequestedServiceSpec,
});

/** Each card in the order the canvas places them, by its place and its words. */
const drawn = () => screen.getAllByRole("link", { hidden: true }).map((card) => ({
  at: card.closest<HTMLElement>(".react-flow__node")?.style.transform, words: card.textContent,
}));

describe("EnvironmentCanvas", () => {
  beforeAll(() => {
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    return () => vi.unstubAllGlobals();
  });
  afterEach(cleanup);

  it.each([
    ["a new status", [service("a"), service("b", "b", "exited"), service("c")]],
    ["a new name", [service("a"), service("b", "bee"), service("c")]],
    ["a new order", [service("c"), service("a"), service("b")]],
    ["a removed Service", [service("b"), service("c")]],
    ["another Environment", [service("d"), service("e")]],
  ])("draws %s a later read brings as a first read would", async (_, later) => {
    const canvas = (services: CanvasService[]) => <EnvironmentCanvas services={services} volumes={[]} serverName={String} />;
    const reread = await open(canvas([service("a"), service("b"), service("c")]));
    const before = drawn();
    reread(canvas(later));
    const after = drawn();
    expect(after).not.toEqual(before);
    cleanup();
    await open(canvas(later));
    expect(after).toEqual(drawn());
  });
});
