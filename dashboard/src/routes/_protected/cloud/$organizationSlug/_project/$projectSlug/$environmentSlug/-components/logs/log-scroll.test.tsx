// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useLogScroll } from "./log-scroll";

const LINE = 24;
const VIEW = 240;

function Log({ lines }: { lines: readonly string[] }) {
  const { element, virtual } = useLogScroll({ count: lines.length, getItemKey: (index) => lines[index] ?? index });
  return <div ref={element} role="log"><div style={{ height: virtual.getTotalSize() }} /></div>;
}

// jsdom lays nothing out, so the log gets the sizes a browser would give it.
beforeEach(() => {
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(VIEW);
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(VIEW);
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(function (this: Element) {
    return Math.max(VIEW, Number.parseFloat(this.firstElementChild?.getAttribute("style")?.match(/height: ([\d.]+)px/)?.[1] ?? "0"));
  });
  Element.prototype.scrollTo = function (this: Element, to?: ScrollToOptions | number) {
    if (typeof to === "object" && to.top !== undefined) this.scrollTop = Math.min(to.top, this.scrollHeight - VIEW);
  };
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const numbered = (from: number, count: number) => Array.from({ length: count }, (_, index) => `line ${from + index}`);
const below = () => {
  const log = screen.getByRole("log");
  return log.scrollHeight - VIEW - log.scrollTop;
};

it("keeps a reader at the end there when another Server's older lines land above the newest", async () => {
  const view = render(<Log lines={numbered(0, 50)} />);
  expect(below()).toBe(0);
  await act(async () => view.rerender(<Log lines={[...numbered(0, 49), ...numbered(100, 30), "line 49"]} />));
  expect(below()).toBe(0);
});

it("leaves a reader who scrolled up where they are", async () => {
  const view = render(<Log lines={numbered(0, 50)} />);
  const log = screen.getByRole("log");
  await act(async () => { log.scrollTop = 10 * LINE; log.dispatchEvent(new Event("scroll")); });
  await act(async () => view.rerender(<Log lines={numbered(0, 90)} />));
  expect(log.scrollTop).toBe(10 * LINE);
});
