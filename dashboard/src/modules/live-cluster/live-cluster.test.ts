import { describe, expect, it } from "vitest";
import type { ContainerObservation } from "@ployz/sdk";
import { besideOf, installedOf, proves } from "./live-cluster";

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

/** A copy of one Service on Server `machine`, as its Server reports it. */
const copy = (machine: string, image: string, gen: number, replicas: number | "global", rotation: ContainerObservation["rotation"] = "in") => ({
  kind: "service_container", machine_id: machine, gen, rotation, runtime: { state: "running", health: "healthy" },
  resolved_spec: { service_id: "web", mode: replicas === "global" ? { mode: "global" } : { mode: "replicated", replicas }, container: { image } },
} as ContainerObservation);

describe("installedOf", () => {
  it.each([
    ["the new version alone, beside copies kept while a Server is off", [copy("1", "a", 1, 2), copy("1", "b", 2, 2), copy("3", "b", 2, 2)], ["b", "b"]],
    ["the new version alone, once a Server that came back took its old copy out", [copy("1", "b", 2, "global"), copy("2", "a", 1, "global", "out")], ["b"]],
    ["both, while a Server still serves the old copy", [copy("1", "b", 2, "global"), copy("2", "a", 1, "global")], ["b", "a"]],
    ["both, after a deploy that stopped partway", [copy("1", "b", 2, 2), copy("3", "a", 1, 2)], ["b", "a"]],
    ["both, while the new copy isn't routed", [copy("1", "a", 1, 1), copy("1", "b", 2, 1, "pending")], ["a", "b"]],
  ])("reads %s", (_, copies, images) => {
    expect(installedOf(copies).map((spec) => spec.container.image)).toEqual(images);
  });
});

describe("besideOf", () => {
  it("counts a replaced copy that still runs as running, and a stopped one as stopped", () => {
    const stopped = { ...copy("1", "old", 0, 1), runtime: { state: "exited", code: 0 } } as ContainerObservation;
    const copies = [copy("1", "a", 1, 1), copy("1", "b", 2, 1), stopped];
    const images = (specs: ReadonlyArray<{ container: { image: string } }>) => specs.map((spec) => spec.container.image);
    const { stopped: gone, replaced } = besideOf(copies, installedOf(copies));
    expect([images(gone), images(replaced)]).toEqual([["old"], ["a"]]);
  });
});
