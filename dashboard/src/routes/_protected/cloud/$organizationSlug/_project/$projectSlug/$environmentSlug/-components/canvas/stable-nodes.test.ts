import { expect, it } from "vitest";
import { keepUnchanged } from "./stable-nodes";

const node = (id: string, x: number, trays: string[] = []) => ({ id, position: { x, y: 0 }, data: { service: { id, name: id }, trays } });

it("keeps every node a rebuild left alone and takes the one that moved", () => {
  const before = [node("a", 0, ["pg-data"]), node("b", 0)];
  const after = keepUnchanged(before, [node("a", 0, ["pg-data"]), node("b", 40)]);
  expect(after[0]).toBe(before[0]);
  expect(after[1]).not.toBe(before[1]);
  expect(after[1]?.position.x).toBe(40);
});

it("takes a node whose data changed deep inside", () => {
  const before = [node("a", 0, ["pg-data"])];
  const after = keepUnchanged(before, [node("a", 0, ["pg-data", "cache"])]);
  expect(after[0]?.data.trays).toEqual(["pg-data", "cache"]);
});

it("keeps the list itself when nothing changed, and drops a node that left", () => {
  const before = [node("a", 0), node("b", 0)];
  expect(keepUnchanged(before, [node("a", 0), node("b", 0)])).toBe(before);
  expect(keepUnchanged(before, [node("a", 0)]).map((kept) => kept.id)).toEqual(["a"]);
});
