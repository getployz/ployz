import { describe, expect, it } from "vitest";
import { placementTerms, placementValue, termProblem } from "./placement-preferences";

describe("placement terms", () => {
  it("round-trips the typed placement a CLI would write", () => {
    const value = { prefer: { servers: ["db-1"], labels: { disk: "nvme" } }, avoid: { services: ["postsell-mysql"], labels: { spot: "true" } } };
    const terms = placementTerms(value);
    expect(terms).toEqual({ prefer: ["server=db-1", "disk=nvme"], avoid: ["service=postsell-mysql", "spot=true"] });
    expect(placementValue(terms)).toEqual(value);
  });

  it("keeps a label keyed server or service a label", () => {
    const value = { avoid: { servers: ["db-1"], labels: { server: "east", service: "batch" } } };
    expect(placementValue(placementTerms(value))).toEqual(value);
  });

  it("clears to null when both sides are empty", () => {
    expect(placementValue({ prefer: [], avoid: ["spot=true"] })).toEqual({ avoid: { labels: { spot: "true" } } });
    expect(placementValue({ prefer: [], avoid: [] })).toBeNull();
  });

  it("refuses terms the Engine would refuse", () => {
    expect(termProblem("nvme")).not.toBeNull();
    expect(termProblem("disk=")).not.toBeNull();
    expect(termProblem("region=us")).toMatch(/replicas row/);
    expect(termProblem("label:pool=boat")).toMatch(/replicas row/);
    expect(termProblem("disk=nvme")).toBeNull();
  });
});
