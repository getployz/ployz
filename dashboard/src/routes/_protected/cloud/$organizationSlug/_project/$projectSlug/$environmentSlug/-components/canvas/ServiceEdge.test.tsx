// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { Position, ReactFlow, ReactFlowProvider, type Node } from "@xyflow/react";
import { afterEach, beforeAll, expect, it } from "vitest";
import { ServiceEdge } from "./ServiceEdge";
import type { ServiceEdge as ServiceEdgeType } from "./types";

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});

afterEach(cleanup);

const WIDTH = 288;
const HEIGHT = 144;

function canvas(services: number, linksEach: number) {
  const columns = Math.ceil(Math.sqrt(services));
  const nodes: Node[] = Array.from({ length: services }, (_, index) => ({
    id: `s${index}`,
    position: { x: (index % columns) * 400, y: Math.floor(index / columns) * 240 },
    width: WIDTH,
    height: HEIGHT,
    measured: { width: WIDTH, height: HEIGHT },
    handles: [
      { type: "source", position: Position.Top, x: WIDTH / 2, y: 0, width: 1, height: 1 },
      { type: "target", position: Position.Bottom, x: WIDTH / 2, y: HEIGHT, width: 1, height: 1 },
    ],
    data: {},
  } satisfies Node));
  const edges: ServiceEdgeType[] = nodes.flatMap((node, index) => Array.from({ length: linksEach }, (_, step) => {
    const target = `s${(index + 1 + step * 7) % services}`;
    return { id: `service:${node.id}:${target}`, source: node.id, target, type: "service", data: { reader: node.id, read: target, keys: ["PORT"] } };
  }));
  return { nodes, edges };
}

function draw({ nodes, edges }: ReturnType<typeof canvas>) {
  const started = performance.now();
  const view = render(
    <ReactFlowProvider>
      <div style={{ width: 1200, height: 800 }}>
        <ReactFlow nodes={nodes} edges={edges} edgeTypes={{ service: ServiceEdge }} width={1200} height={800} />
      </div>
    </ReactFlowProvider>,
  );
  return { view, edges, ms: performance.now() - started };
}

it("draws a line from the side of one card into the top of a card below it", () => {
  const { nodes } = canvas(4, 0);
  const { view } = draw({ nodes, edges: [{ id: "service:s0:s3", source: "s0", target: "s3", type: "service", data: { reader: "s0", read: "s3", keys: ["PORT"] } }] });
  const path = view.container.querySelector('[data-id="service:s0:s3"] .react-flow__edge-path');
  expect(path?.getAttribute("d")).toBe(`M${WIDTH},${HEIGHT / 2} L${400 + WIDTH / 2},${HEIGHT / 2} L${400 + WIDTH / 2},240`);
});

it("draws a 100-Service canvas with 500 links quickly", () => {
  draw(canvas(10, 2));
  cleanup();
  const { view, edges, ms } = draw(canvas(100, 5));
  expect(view.container.querySelectorAll(".react-flow__edge-path")).toHaveLength(edges.length);
  expect(ms).toBeLessThan(3000);
});
