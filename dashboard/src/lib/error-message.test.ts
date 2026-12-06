import { expect, it } from "vitest";
import { toErrorMessage } from "./error-message";

it("shows Cloud's own words for its error, and the fallback for anything else", () => {
  expect(toErrorMessage({ _tag: "PublicError", code: "CONFLICT", message: "That name is taken." }, "Couldn't rename.")).toBe("That name is taken.");
  expect(toErrorMessage("soak injected", "Couldn't rename.")).toBe("Couldn't rename.");
});
