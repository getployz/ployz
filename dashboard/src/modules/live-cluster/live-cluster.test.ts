import type { ContainerObservation } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { machineFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { canvasServices } from "./environment-model";
import { besideOf, Fleet, installedOf, openFleet, proves } from "./live-cluster";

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
    fleet: new Fleet([], null), namespace: "shop--production", services: [{ id: "a", name: "web", copies }], installed: installedOf(copies), stopped: [], replaced: [], volumes: [], complete: true, lastRan: null, unanswered: [],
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
    /** The Servers it lists, each by the name whose identity it gives them. */
    readonly lists?: Readonly<Record<string, string>>;
    /** One more entry on its list, by the name whose identity it gives. */
    readonly repeats?: readonly [listed: string, by: string];
    readonly key?: string;
    /** It connects, then answers nothing. */
    readonly hangs?: true;
    /** It reports the key without holding it. */
    readonly forges?: true;
  };
  const identityOf = (name: string) => name.charCodeAt(0).toString(16).padStart(64, "0");
  /** Connect to `servers`, of which Cloud names `named` in that order, and record each dial and each connection still open. */
  const connecting = (servers: Record<string, FakeServer>, named = Object.keys(servers)) => {
    const open = new Set<string>();
    const dialed: string[] = [];
    const shown: Fleet[] = [];
    const forged = new WeakSet<object>();
    const names = Object.keys(servers);
    const dial = async (identity: string): Promise<Machine> => {
      const name = names.find((candidate) => identityOf(candidate) === identity) ?? "";
      const { after, lists = Object.fromEntries(names.map((each) => [each, each])), repeats, key = "cluster", hangs, forges } = servers[name] ?? { after: null };
      dialed.push(name);
      if (after === null) return new Promise<never>(() => {});
      await new Promise((resolve) => setTimeout(resolve, after));
      open.add(name);
      const machine = {
        close: async () => void open.delete(name),
        stream: async function* () {},
        call: async (command: string) => {
          if (hangs) return new Promise<never>(() => {});
          if (command === "inspect") return { sealing: { kind: "held", public_key: key } };
          return { machines: [...Object.entries(lists), ...(repeats === undefined ? [] : [repeats])].map(([listed, by]) => {
            const machine = machineFixture(listed, listed);
            return { machine: { ...machine, runtime: { ...machine.runtime, management_identity: identityOf(by) } }, membership: "up" };
          }) };
        },
      };
      if (forges) forged.add(machine);
      return machine;
    };
    const page = new AbortController();
    const terms = { cluster: "cluster", members: [], servers: named.map((name) => ({ id: name, name, identity: identityOf(name) })) };
    const connect = () => openFleet(terms, (fleet) => shown.push(fleet), page.signal, { dial, proves: async (machine) => forged.has(machine) ? "It didn't prove it." : null });
    return { open, dialed, shown, connect, leave: () => page.abort() };
  };
  const reached = (fleet: Fleet | undefined) => fleet?.reached.map((server) => server.name);

  it("shows each Server as it answers, while an offline one is still dialed", async () => {
    const { open, shown, connect } = connecting({ a: { after: 100 }, b: { after: null }, c: { after: 4_000 } });
    const final = connect();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map(reached)).toEqual([["a"]]);
    expect(shown[0]).toMatchObject({ settled: false, servers: [{ name: "a" }, { name: "b", problem: null }, { name: "c", problem: null }] });
    await vi.advanceTimersByTimeAsync(5_000);
    expect(reached(shown.at(-1))).toEqual(["a", "c"]);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(await final).toMatchObject({ settled: true, servers: [{ name: "a" }, { name: "b", problem: expect.stringMatching(/in time/u) }, { name: "c" }] });
    expect([...open]).toEqual(["a", "c"]);
  });

  it("enters by the next Server Cloud names when one is off, or connects and then hangs", async () => {
    const { open, connect } = connecting({ a: { after: null }, b: { after: 0, hangs: true }, c: { after: 100 } });
    const final = connect();
    await vi.advanceTimersByTimeAsync(31_000);
    expect(reached(await final)).toEqual(["c"]);
    expect([...open]).toEqual(["c"]);
  });

  it("takes the list of the first Server Cloud names, though a faster one lists the same Servers as itself", async () => {
    const own = { a: "a", b: "b" };
    const { open, shown, connect } = connecting({ a: { after: 3_000, lists: own }, b: { after: 100, lists: own }, x: { after: 0, lists: { a: "x", b: "x" }, key: "x's" } }, ["a", "x"]);
    const final = connect();
    await vi.advanceTimersByTimeAsync(12_000);
    expect(await final).toMatchObject({ settled: true, cluster: "cluster", servers: [{ name: "a", problem: null }, { name: "b", problem: null }] });
    expect(shown.every((fleet) => fleet.cluster === "cluster")).toBe(true);
    expect([...open].sort()).toEqual(["a", "b"]);
  });

  it("refuses every Server once two prove different Sealing keys, however late the second answers", async () => {
    const { open, shown, connect } = connecting({ a: { after: 100 }, b: { after: 9_000, key: "another" }, c: { after: 9_500 } });
    const final = connect();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map(reached)).toEqual([["a"]]);
    await vi.advanceTimersByTimeAsync(9_000);
    expect(await final).toMatchObject({ cluster: null, reached: [], servers: [{ problem: expect.stringMatching(/don't agree/u) }, {}, {}] });
    expect(open.size).toBe(0);
  });

  it("leaves out only the Server that can't prove the key it reports, and one no Server lists", async () => {
    const lists = { a: "a", forger: "forger" };
    const { open, connect } = connecting({ stale: { after: 0, lists }, a: { after: 100, lists }, forger: { after: 0, forges: true } }, ["stale", "a"]);
    const final = connect();
    await vi.advanceTimersByTimeAsync(12_000);
    expect(await final).toMatchObject({ cluster: "cluster", servers: [{ name: "a", problem: null }, { name: "forger", problem: "It didn't prove it." }] });
    expect([...open]).toEqual(["a"]);
  });

  it.each([
    ["before", { a: { after: 100, forges: true }, b: { after: 500, key: "another" } }],
    ["after", { a: { after: 100, key: "another" }, b: { after: 500, forges: true } }],
  ] as const)("refuses every Server when one that can't prove its key reports it %s another proves a different one", async (_, servers) => {
    const { open, connect } = connecting(servers);
    const final = connect();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(await final).toMatchObject({ settled: true, cluster: null, reached: [] });
    expect(open.size).toBe(0);
  });

  it("keeps both entries of a list that names one Server twice, so neither hides the other's silence or connection", async () => {
    const { open, shown, connect } = connecting({ a: { after: 100, lists: { a: "a" }, repeats: ["a", "b"] }, b: { after: null } }, ["a"]);
    const final = connect();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map((fleet) => fleet.complete)).toEqual([false]);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(await final).toMatchObject({ complete: false, servers: [{ problem: null }, { problem: expect.stringMatching(/in time/u) }] });
    expect([...open]).toEqual(["a"]);
  });

  it("opens one connection for two Servers listed under one identity", async () => {
    const { open, dialed, connect } = connecting({ a: { after: 0, lists: { a: "a", b: "b", c: "b" } }, b: { after: 100 } }, ["a"]);
    const final = connect();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(reached(await final)).toEqual(["a", "b", "c"]);
    expect([dialed, [...open]]).toEqual([["a", "b"], ["a", "b"]]);
  });

  it("leaves no connection open once the page closes, and dials nothing after", async () => {
    const { open, dialed, shown, connect, leave } = connecting({ a: { after: 100 }, b: { after: 5_000 }, c: { after: 12_000 } });
    const final = expect(connect()).rejects.toThrow();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(shown.map(reached)).toEqual([["a"]]);
    leave();
    await final;
    await vi.advanceTimersByTimeAsync(20_000);
    expect(open.size).toBe(0);
    dialed.length = 0;
    await expect(connect()).rejects.toThrow();
    expect(dialed).toEqual([]);
  });
});
