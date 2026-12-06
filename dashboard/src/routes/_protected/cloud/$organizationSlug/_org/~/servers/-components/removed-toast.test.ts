import { describe, expect, it } from "vitest";
import { removedToast } from "./removed-toast";

describe("removedToast", () => {
  it("says Cloud keeps its hold when it does", () => {
    const reason = "Cloud was paired with a new Cluster since.";
    expect(removedToast("web-1", { release: { kind: "kept", reason } })).toEqual({
      warning: true,
      message: `web-1 left the cluster. Cloud keeps its hold: ${reason}`,
    });
  });

});
