import { describe, expect, it } from "vitest";
import { escapedLines } from "./config-contents";

describe("escapedLines", () => {
  it("shows a bidi override or a cursor escape in a config file as itself, keeping its lines", () => {
    expect(escapedLines("a\u202Eb\n\u001b[2Jc")).toBe("a\\u{202e}b\n\\u{1b}[2Jc");
  });
});
