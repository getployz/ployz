// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { Command, CommandGroup, CommandInput, CommandItem, CommandList } from "./command";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("scrolls to the new best match, not the item that was selected before the search", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const scrolled: (string | null)[] = [];
  Element.prototype.scrollIntoView = function (this: Element) {
    scrolled.push(this.getAttribute("data-value"));
  };
  render(
    <Command>
      <CommandInput />
      <CommandList>
        <CommandGroup>
          <CommandItem value="9Router" keywords={["routes coding tools across providers"]}>9Router</CommandItem>
          <CommandItem value="Blinko">Blinko</CommandItem>
          <CommandItem value="Sentry">Sentry</CommandItem>
        </CommandGroup>
      </CommandList>
    </Command>,
  );
  await screen.findByRole("option", { name: "9Router", selected: true });

  scrolled.length = 0;
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "S" } });

  await screen.findByRole("option", { name: "Sentry", selected: true });
  expect(scrolled.at(-1)).toBe("Sentry");
});
