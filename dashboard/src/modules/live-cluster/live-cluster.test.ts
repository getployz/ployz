import type { ContainerObservation } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { canvasServices } from "./environment-model";
import { installedOf, proves } from "./live-cluster";

/** A real 32-byte X25519 public key, standing in for the Cluster's Sealing key. */
const CLUSTER = "3p7bfXt9wbTTW2HC7OQ1Nhm6ahdqYXLnXHLfjXaQHC8=";

const answering = (answer: () => { readonly nonce: string }) => ({ call: async () => answer() });

describe("proves", () => {
  it("refuses a Server that answers without opening the proof, as one reporting a key it doesn't hold does", async () => {
    const replayed = answering(() => ({ nonce: btoa(String.fromCharCode(...new Uint8Array(32))) }));
    expect(await proves(replayed, CLUSTER)).toMatch(/didn't prove/u);
  });

  it("refuses a Server that refuses the proof, as an older one or one holding no key does", async () => {
    const refusing = answering(() => { throw new Error("unknown capability ployz.cluster.prove.v1"); });
    expect(await proves(refusing, CLUSTER)).toMatch(/didn't prove.*unknown capability/u);
  });
});

describe("a Service whose copies say different counts, as an older Server leaves them after a scale", () => {
  const copy = (gen: number, replicas: number, image: string, rotation: "in" | "out" = "in") => ({
    kind: "service_container", machine_id: `m${gen}`, gen, rotation, created_at_unix_nanos: gen, runtime: { state: "running", health: "healthy" },
    resolved_spec: { service_id: "a", name: "web", mode: { mode: "replicated", replicas }, container: { image } },
  } as ContainerObservation);
  const drawn = (copies: ContainerObservation[]) => canvasServices({
    namespace: "shop--production", services: [{ id: "a", name: "web", copies }], installed: installedOf(copies), stopped: [], volumes: [], complete: true, unanswered: [],
  }, {} as Parameters<typeof canvasServices>[1], (id) => id)[0];

  it("is one Service to edit, at the count its newest routed copy says", () => {
    expect(drawn([copy(1, 1, "web:1"), copy(2, 2, "web:1"), copy(3, 5, "web:1", "out")]))
      .toMatchObject({ mixed: false, spec: { mode: { replicas: 2 } } });
  });

  it("stays mixed when more than the count differs", () => {
    expect(drawn([copy(1, 1, "web:1"), copy(2, 2, "web:2")])).toMatchObject({ mixed: true });
  });
});
