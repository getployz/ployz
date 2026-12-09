// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it } from "vitest";
import { Sheet, SheetContent, SheetTitle } from "./sheet";

afterEach(cleanup);

function Settings() {
  const [open, setOpen] = useState(true);
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetContent>
        <SheetTitle>Settings</SheetTitle>
        <input aria-label="Name" />
        <textarea aria-label="Notes" />
        <input type="search" aria-label="Search" />
      </SheetContent>
    </Sheet>
  );
}

it.each(["Name", "Notes", "Search"])("leaves the %s field on the first Escape, keeping its value, and closes on the next", async (label) => {
  render(<Settings />);
  const sheet = await screen.findByRole("dialog", { name: "Settings" });
  const field = screen.getByLabelText<HTMLInputElement | HTMLTextAreaElement>(label);
  field.focus();
  fireEvent.change(field, { target: { value: "staged" } });

  expect(fireEvent.keyDown(field, { key: "Escape" })).toBe(false);
  expect(screen.getByRole("dialog", { name: "Settings" })).toBe(sheet);
  expect(document.activeElement).toBe(sheet);
  expect(field.value).toBe("staged");

  fireEvent.keyDown(sheet, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull());
});
