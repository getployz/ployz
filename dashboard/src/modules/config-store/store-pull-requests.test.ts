import { describe, expect, it } from "vitest";
import type { FollowHint, RowId } from "@ployz/sdk";
import { hintNotes } from "./store-pull-requests";

describe("hintNotes", () => {
  const hint = (name: string): FollowHint =>
    ({ from: "production", row: `w:${name}` as RowId, node: "web", kind: "service", name, value: "x" });
  it("puts a hint beside the change in its row, the rest after", () => {
    const notes = hintNotes([hint("startCommand"), hint("env.KEY")], new Set(["w:startCommand" as RowId]));
    expect(notes.at("w:startCommand" as RowId).map((note) => note.name)).toEqual(["startCommand"]);
    expect(notes.rest.map((note) => note.name)).toEqual(["env.KEY"]);
  });
});
