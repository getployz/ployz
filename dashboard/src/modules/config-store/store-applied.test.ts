import { describe, expect, it } from "vitest";
import { appliedMessage, fileMark } from "./store-applied";

const applied = { source: "ployz.ts", commit: "3f2a91c0d4e5", by: "nick", at: 200 };

describe("the Deploy message an apply prefills", () => {
  it("names the commit only while the apply is newer than the last Deploy", () => {
    expect(appliedMessage(applied, -Infinity)).toBe("ployz.ts @ 3f2a91c");
    expect(appliedMessage(applied, 199)).toBe("ployz.ts @ 3f2a91c");
    expect(appliedMessage(applied, 200)).toBe("");
    expect(appliedMessage({ ...applied, commit: null }, 100)).toBe("ployz.ts");
  });

  it("stays blank until the Deployments load", () => {
    expect(appliedMessage(applied, undefined)).toBe("");
  });
});

describe("the mark on a field ployz.ts sets", () => {
  it("says the file sets it, and what the next apply puts back once it differs", () => {
    expect(fileMark(3, 3)).toBe("Set in ployz.ts");
    expect(fileMark(3, 2)).toBe("ployz.ts sets 3. Your next apply sets it back.");
    expect(fileMark(undefined, 2)).toBeUndefined();
  });
});
