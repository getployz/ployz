import type { ContainerObservation } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { machineFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { canvasServices } from "./environment-model";
import { besideOf, type Fleet, installedOf, openFleet, proves } from "./live-cluster";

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
  const counted = (gen: number, replicas: number, image: string, rotation: "in" | "out" = "in") => ({
    kind: "service_container", machine_id: `m${gen}`, gen, rotation, created_at_unix_nanos: gen, runtime: { state: "running", health: "healthy" },
    resolved_spec: { service_id: "a", name: "web", mode: { mode: "replicated", replicas }, container: { image } },
  } as ContainerObservation);
  const drawn = (copies: ContainerObservation[]) => canvasServices({
    namespace: "shop--production", services: [{ id: "a", name: "web", copies }], installed: installedOf(copies), stopped: [], replaced: [], volumes: [], complete: true, lastRan: null, unanswered: [],
  }, {} as Parameters<typeof canvasServices>[1], (id) => id)[0];

  it("is one Service to edit, at the count its newest routed copy says", () => {
    expect(drawn([counted(1, 1, "web:1"), counted(2, 2, "web:1"), counted(3, 5, "web:1", "out")]))
      .toMatchObject({ mixed: false, spec: { mode: { replicas: 2 } } });
  });

  it("stays mixed when more than the count differs", () => {
    expect(drawn([counted(1, 1, "web:1"), counted(2, 2, "web:2")])).toMatchObject({ mixed: true });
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

describe("openFleet", () => {
  beforeAll(async () => void await import("@ployz/sdk/config"));
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  type FakeServer = {
    /** How long its dial takes; null never answers. */
    readonly after: number | null;
    readonly lists?: ReadonlyArray<string>;
    readonly key?: string;
    /** It connects, then answers nothing. */
    readonly hangs?: true;
    /** It reports the key without holding it. */
    readonly forges?: true;
  };
  const identityOf = (name: string) => name.charCodeAt(0).toString(16).padStart(64, "0");
  /** Connect to `servers`, which Cloud names in this order, and record each connection still open. */
  const connecting = (servers: Record<string, FakeServer>) => {
    const open = new Set<string>();
    const shown: Fleet[] = [];
    const forged = new WeakSet<object>();
    const names = Object.keys(servers);
    const dial = async (identity: string): Promise<Machine> => {
      const name = names.find((candidate) => identityOf(candidate) === identity) ?? "";
      const { after, lists = names, key = "cluster", hangs, forges } = servers[name] ?? { after: null };
      if (after === null) return new Promise<never>(() => {});
      await new Promise((resolve) => setTimeout(resolve, after));
      open.add(name);
      const machine = {
        close: async () => void open.delete(name),
        stream: async function* () {},
        call: async (command: string) => {
          if (hangs) return new Promise<never>(() => {});
          if (command === "inspect") return { sealing: { kind: "held", public_key: key } };
          return { machines: lists.map((listed) => {
            const machine = machineFixture(listed, listed);
            return { machine: { ...machine, runtime: { ...machine.runtime, management_identity: identityOf(listed) } }, membership: "up" };
          }) };
        },
      };
      if (forges) forged.add(machine);
      return machine;
    };
    const page = new AbortController();
    const terms = { cluster: "cluster", members: [], servers: names.map((name) => ({ id: name, name, identity: identityOf(name) })) };
    const final = openFleet(terms, (fleet) => shown.push(fleet), page.signal, { dial, proves: async (machine) => forged.has(machine) ? "It didn't prove it." : null });
    return { open, shown, final, leave: () => page.abort() };
  };
  const reached = (fleet: Fleet | undefined) => fleet?.reached.map((server) => server.name);

  it("shows the Servers that answer while the first one Cloud names is off, and lets a slow one join", async () => {
    const { open, shown, final } = connecting({ a: { after: null }, b: { after: 100 }, c: { after: 4_000 } });
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map(reached)).toEqual([["b"]]);
    expect(shown[0]).toMatchObject({ settled: false, servers: [{ name: "a", problem: null }, { name: "b" }, { name: "c", problem: null }] });
    await vi.advanceTimersByTimeAsync(4_000);
    expect(reached(shown.at(-1))).toEqual(["b", "c"]);
    await vi.advanceTimersByTimeAsync(5_000);
    const fleet = await final;
    expect(fleet).toMatchObject({ settled: true, servers: [{ name: "a", problem: expect.stringMatching(/in time/u) }, { name: "b" }, { name: "c" }] });
    expect([...open]).toEqual(["b", "c"]);
  });

  it("goes on past a Server that connects first and then hangs", async () => {
    const { shown } = connecting({ a: { after: 0, hangs: true }, b: { after: 100 } });
    await vi.advanceTimersByTimeAsync(2_000);
    expect(shown.map(reached)).toEqual([["b"]]);
  });

  it("refuses every Server once one reports another Sealing key, however late it answers", async () => {
    const { open, shown, final } = connecting({ a: { after: 100 }, b: { after: 9_000, key: "another" } });
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map(reached)).toEqual([["a"]]);
    await vi.advanceTimersByTimeAsync(8_000);
    const fleet = await final;
    expect(fleet).toMatchObject({ cluster: null, reached: [], servers: [{ problem: expect.stringMatching(/don't agree/u) }, {}] });
    expect(open.size).toBe(0);
  });

  it("ends with the list of the first Server Cloud names that answered, however fast another one is", async () => {
    const { open, shown, final } = connecting({ a: { after: 3_000, lists: ["a", "b"] }, b: { after: 3_100 }, wrong: { after: 0, lists: ["wrong"] } });
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.every((fleet) => !fleet.settled)).toBe(true);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(reached(await final)).toEqual(["a", "b"]);
    expect([...open]).toEqual(["a", "b"]);
  });

  it("closes a connection to an identity no Server lists, and to a Server that doesn't prove the key", async () => {
    const lists = ["a", "forger"];
    const { open, final } = connecting({ a: { after: 100, lists }, stale: { after: 200, lists }, forger: { after: 0, lists, forges: true } });
    await vi.advanceTimersByTimeAsync(2_000);
    expect(reached(await final)).toEqual(["a"]);
    expect([...open]).toEqual(["a"]);
  });

  it("leaves no connection open when the page closes while Servers still answer, or one answers too late", async () => {
    const left = connecting({ a: { after: 100 }, b: { after: 5_000 } });
    await vi.advanceTimersByTimeAsync(1_000);
    left.leave();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(left.open.size).toBe(0);
    const late = connecting({ a: { after: 15_000 } });
    await vi.advanceTimersByTimeAsync(20_000);
    expect((await late.final).reached).toEqual([]);
    expect(late.open.size).toBe(0);
  });
});
