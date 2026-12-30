import { describe, expect, it } from "vitest";
import { bytesText } from "./size";

describe("bytesText", () => {
  it("says sizes as the CLI does, in decimal units with one decimal", () => {
    expect([0, 812, 8192, 999_960, 34.5e9, 428_959_858_688, 459_233_714_432].map(bytesText))
      .toEqual(["0 B", "812 B", "8.2 KB", "1 MB", "34.5 GB", "429 GB", "459.2 GB"]);
  });
});
