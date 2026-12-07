// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Link, Outlet, RouterProvider, useParams } from "@tanstack/react-router";
import { ReactFlow } from "@xyflow/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO } from "#/lib/environment-routes";
import type { ServiceIssue } from "./node-status";
import { IssuesBadge } from "./node-status-view";

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

const OOM_ISSUE: ServiceIssue = {
  kind: "trouble",
  tone: "warn",
  label: "OOM",
  detail: null,
  tab: "monitoring",
};

const EXIT_ISSUE: ServiceIssue = {
  kind: "down",
  tone: "bad",
  label: "Crashed",
  detail: null,
  tab: "logs",
};

function renderBadgeInCanvasNode(issues: readonly ServiceIssue[]) {
  const onNodeDragStart = vi.fn();

  function ServiceNode() {
    const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
    return (
      <Link to={ENVIRONMENT_SERVICE_ROUTE_TO} params={{ ...params, serviceId: "pg-id" }}>
        <span>postgres</span>
        <IssuesBadge issues={issues} serviceId="pg-id" />
      </Link>
    );
  }

  const nodeTypes = { service: ServiceNode };
  const nodes = [{ id: "pg-id", type: "service", position: { x: 0, y: 0 }, width: 288, height: 144, measured: { width: 288, height: 144 }, data: {} }];

  const root = createRootRoute({ component: Outlet });
  const protectedRoute = createRoute({ getParentRoute: () => root, id: "_protected", component: Outlet });
  const organization = createRoute({ getParentRoute: () => protectedRoute, path: "cloud/$organizationSlug", component: Outlet });
  const projectGroup = createRoute({ getParentRoute: () => organization, id: "_project", component: Outlet });
  const environment = createRoute({
    getParentRoute: () => projectGroup,
    path: "$projectSlug/$environmentSlug",
    component: function EnvironmentHarness() {
      return (
        <div style={{ width: 800, height: 600 }}>
          <ReactFlow
            nodes={nodes}
            nodeTypes={nodeTypes}
            width={800}
            height={600}
            onNodeClick={() => {}}
            onNodeDragStart={onNodeDragStart}
          />
          <Outlet />
        </div>
      );
    },
  });
  const canvasGroup = createRoute({ getParentRoute: () => environment, id: "_canvas", component: Outlet });
  const serviceRoute = createRoute({
    getParentRoute: () => canvasGroup,
    path: "services/$serviceId",
    component: () => <div data-testid="service-page">Service page</div>,
  });

  const router = createRouter({
    routeTree: root.addChildren([
      protectedRoute.addChildren([
        organization.addChildren([
          projectGroup.addChildren([
            environment.addChildren([canvasGroup.addChildren([serviceRoute])]),
          ]),
        ]),
      ]),
    ]),
    history: createMemoryHistory({ initialEntries: ["/cloud/acme/shop/production"] }),
  });

  render(<RouterProvider router={router} />);
  return { router, onNodeDragStart };
}

function fireMouseWithView(target: Document | Element | Node | Window, type: string, init: MouseEventInit) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, ...init });
  Object.defineProperty(event, "view", { value: window });
  fireEvent(target, event);
}

describe("IssuesBadge", () => {
  it("opens the multi-issue popover on mouse click inside a draggable canvas node without starting a drag or navigating, and navigates on item click", async () => {
    const { router, onNodeDragStart } = renderBadgeInCanvasNode([OOM_ISSUE, EXIT_ISSUE]);
    const trigger = await screen.findByRole("button", { name: /OOM/ });
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    const docMouseDown = vi.fn();
    document.addEventListener("mousedown", docMouseDown);
    try {
      fireEvent.pointerDown(trigger, { pointerType: "mouse", button: 0, clientX: 100, clientY: 100 });
      fireMouseWithView(trigger, "mousedown", { button: 0, clientX: 100, clientY: 100 });
      fireMouseWithView(window, "mousemove", { button: 0, clientX: 102, clientY: 101 });
      fireEvent.pointerUp(trigger, { pointerType: "mouse", button: 0, clientX: 102, clientY: 101 });
      fireMouseWithView(window, "mouseup", { button: 0, clientX: 102, clientY: 101 });
      fireEvent.click(trigger, { detail: 1 });
    } finally {
      document.removeEventListener("mousedown", docMouseDown);
    }

    expect(docMouseDown).toHaveBeenCalledTimes(1);
    expect(onNodeDragStart).not.toHaveBeenCalled();

    await waitFor(() => {
      expect(trigger.getAttribute("aria-expanded")).toBe("true");
    });
    expect(router.state.location.pathname).toBe("/cloud/acme/shop/production");
    expect(screen.queryByTestId("service-page")).toBeNull();

    const dialog = await screen.findByRole("dialog", { name: "Issues" });
    const oomItem = within(dialog).getByRole("link", { name: /OOM/ });
    expect(within(dialog).getByRole("link", { name: /Crashed/ })).toBeTruthy();

    fireEvent.click(oomItem);

    await waitFor(() => {
      expect(router.state.location.pathname).toBe("/cloud/acme/shop/production/services/pg-id");
    });
    expect(router.state.location.searchStr).toBe("?tab=monitoring");
    await waitFor(() => {
      expect(trigger.getAttribute("aria-expanded")).toBe("false");
    });
  });

  it("opens the multi-issue popover on keyboard Enter and Space without triggering card Link navigation", async () => {
    const { router } = renderBadgeInCanvasNode([OOM_ISSUE, EXIT_ISSUE]);
    const trigger = await screen.findByRole("button", { name: /OOM/ });

    trigger.focus();
    fireEvent.keyDown(trigger, { key: "Enter" });
    await waitFor(() => {
      expect(trigger.getAttribute("aria-expanded")).toBe("true");
    });
    expect(router.state.location.pathname).toBe("/cloud/acme/shop/production");

    fireEvent.keyDown(trigger, { key: "Escape" });
    await waitFor(() => {
      expect(trigger.getAttribute("aria-expanded")).toBe("false");
    });

    fireEvent.keyDown(trigger, { key: " " });
    fireEvent.keyUp(trigger, { key: " " });
    await waitFor(() => {
      expect(trigger.getAttribute("aria-expanded")).toBe("true");
    });
    expect(router.state.location.pathname).toBe("/cloud/acme/shop/production");
  });

  it("navigates directly to the single issue tab without triggering a node drag or the card Link default navigation", async () => {
    const { router, onNodeDragStart } = renderBadgeInCanvasNode([OOM_ISSUE]);
    const badge = await screen.findByRole("link", { name: "OOM, 1 issue" });

    fireMouseWithView(badge, "mousedown", { button: 0, clientX: 100, clientY: 100 });
    fireMouseWithView(window, "mousemove", { button: 0, clientX: 102, clientY: 101 });
    fireMouseWithView(window, "mouseup", { button: 0, clientX: 102, clientY: 101 });
    fireEvent.click(badge);

    expect(onNodeDragStart).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(router.state.location.pathname).toBe("/cloud/acme/shop/production/services/pg-id");
    });
    expect(router.state.location.searchStr).toBe("?tab=monitoring");
  });
});
