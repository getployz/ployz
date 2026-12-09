// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";

describe("ConfirmableInput", () => {
  afterEach(cleanup);

  it("waits for its check when it renames, whatever focus does", () => {
    const onConfirm = vi.fn();
    render(<ConfirmableInput aria-label="Name" commit="check" value="shop-2" isDirty onValueChange={vi.fn()} onConfirm={onConfirm} />);
    fireEvent.blur(screen.getByLabelText("Name"));
    expect(onConfirm).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(onConfirm).toHaveBeenCalledOnce();
  });

  it("leaves for the panel when Escape cancels a draft that unmounts the field", () => {
    function AddFile() {
      const [adding, setAdding] = useState(true);
      return <section aria-label="Panel" tabIndex={-1}>
        {adding ? <ConfirmableInput aria-label="Path" value="/etc/app" isDirty onValueChange={vi.fn()} onCancel={() => setAdding(false)} /> : null}
      </section>;
    }
    render(<AddFile />);
    const input = screen.getByLabelText("Path");
    input.focus();
    fireEvent.keyDown(input, { key: "Escape" });

    expect(screen.queryByLabelText("Path")).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("region", { name: "Panel" }));
  });
});
