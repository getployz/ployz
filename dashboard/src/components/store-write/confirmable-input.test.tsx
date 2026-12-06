// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
});
