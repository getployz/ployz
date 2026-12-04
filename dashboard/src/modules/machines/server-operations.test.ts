import type { ConfigStore, MachineId, RuntimeView } from "@ployz/sdk";
import { RpcError } from "#/modules/runtime/ployz.server";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { operationDigest } from "#/modules/operations/gate.server";
import { Effect, Layer } from "effect";
import { CloudStore, ConfigStoreOpenFailure } from "#/modules/config-store/store-sdk.server";
import { cleanPlan, drainPlan, drainRefusal, forgetLoses, setPlan, nameLostVolumes, removePlan, volumeLabels } from "#/modules/machines/server-operations.server";
import type { ServerPolicyChange } from "#/modules/machines/server-policy";

const here = "a".repeat(32);
const there = "b".repeat(32);

type Slot = {
  machine: string;
  mode?: "replicated" | "global";
  volumes?: number;
  mounts?: Record<string, string>;
  state?: string;
  at?: number;
};

/** A frame from an entry that heard both Servers answer but `unanswered`; `answered` overrides who it heard. */
const frame = (services: Record<string, Slot[]>, unanswered: string[] = [], answered = [here, there].filter((id) => !unanswered.includes(id))) => {
  const listed = Object.entries(services).map(([identity, slots]) => {
    const [namespace, name] = identity.split("/");
    return {
      identity,
      service_id: name,
      containers: slots.map((slot, index) => ({
        kind: "service_container",
        container_id: `${identity}-${index}`,
        namespace,
        machine_id: slot.machine,
        runtime: { state: slot.state ?? "running" },
        created_at_unix_nanos: slot.at ?? 1,
        resolved_spec: {
          name,
          mode: { mode: slot.mode ?? "replicated" },
          volumes: [
            ...Array.from({ length: slot.volumes ?? 0 }, () => ({ reference: "v", source: { kind: "bind" } })),
            ...Object.keys(slot.mounts ?? {}).map((docker, index) => ({ reference: `r${index}`, source: { kind: "ordinary", name: docker } })),
          ],
          mounts: Object.values(slot.mounts ?? {}).map((target, index) => ({ volume: `r${index}`, target })),
        },
      })),
    };
  });
  return asTestDouble<RuntimeView>()({
    machines: [here, there].map((id) => ({
      machine: { id, name: id === here ? "fra-1" : "fra-2", accepts_services: true },
      heard: unanswered.includes(id) ? "unanswered" : answered.includes(id) ? "answered" : undefined,
    })),
    services: listed,
    containers: listed.flatMap((service) => service.containers),
    incomplete: [],
  });
};

describe("drainPlan", () => {
  it("moves stateless Services, keeps ones a Volume holds, and destroys nothing", () => {
    const plan = drainPlan(frame({
      "shop/web": [{ machine: here }],
      "shop/db": [{ machine: here, volumes: 1 }],
      "shop/elsewhere": [{ machine: there }],
      "other/web": [{ machine: here }],
      "ployz-system/proxy": [{ machine: here, mode: "global" }],
    }), new Set(["shop", "ployz-system"]), here);

    expect(plan).toEqual({
      subject: `server:${here}`,
      verb: "drain",
      name: "fra-1",
      preview: { server: here, moves: ["shop/web"], stays: ["shop/db"] },
      effects: [],
      targets: ["shop/db", "shop/web"],
      moves: ["shop/web"],
      globals: [],
      strands: [],
      heard: "answered",
      data: { "shop/db": { kind: "stays", why: "it uses a folder or a Docker volume here" } },
    });
    expect(plan === null ? "no plan" : drainRefusal(plan)).toBeNull();
  });

  // Catches a drain of the last Server that takes services read as harmless, after which every deploy places nothing.
  it("strands what it would move when no other Server that answers takes services", () => {
    const observed = frame({ "shop/web": [{ machine: here }] });
    const off = { ...observed, machines: observed.machines.map((row) => row.machine.id === there ? { ...row, machine: { ...row.machine, accepts_services: false } } : row) };
    expect(drainPlan(off, new Set(["shop"]), here)?.strands).toEqual(["shop/web"]);
    expect(drainPlan(frame({ "shop/web": [{ machine: here }] }, [there]), new Set(["shop"]), here)?.strands).toEqual(["shop/web"]);
    expect(drainPlan(observed, new Set(["shop"]), here)?.strands).toEqual([]);
  });

  // Catches a Global no Project owns slipping past Cloud's gate, which the Engine refuses, as it refuses every one.
  it("refuses for each Service with a Global copy anywhere, owned or not, even beside a replicated copy here", () => {
    const plan = drainPlan(frame({
      "shop/web": [{ machine: here }],
      "shop/edge": [{ machine: here, mode: "global" }, { machine: there, mode: "global" }],
      "shop/metrics": [{ machine: here, at: 2 }, { machine: there, mode: "global", state: "exited" }],
      "other/agent": [{ machine: here, mode: "global" }],
      "other/far": [{ machine: there, mode: "global" }],
    }), new Set(["shop"]), here);

    expect(plan?.globals).toEqual(["other/agent", "shop/edge", "shop/metrics"]);
    expect(plan === null ? "no plan" : drainRefusal(plan)?.message).toBe(
      "agent, edge and metrics run on every server, and draining could stop their last working copies. Remove each, deploy, then add them back with a replica count.",
    );
  });

  // Catches a Drain admitted from rows a Server last reported, which may miss a Global it runs now: one that missed the
  // entry's probes, or one the entry hasn't heard yet, as in a watch's first frame.
  it.each([
    ["missed the entry's probes", frame({ "shop/web": [{ machine: here }] }, [here])],
    ["the entry hasn't heard yet", frame({ "shop/web": [{ machine: here }] }, [], [there])],
  ])("refuses a Server that %s, as the Engine refuses one it can't list", (_, observed) => {
    const plan = drainPlan(observed, new Set(["shop"]), here);

    expect(plan === null ? "no plan" : drainRefusal(plan)?.message).toBe(
      "fra-1 isn't answering, so Cloud can't tell what draining it would stop. Try again once it answers.",
    );
  });



  it("weighs a Service by its newest slot on the Server", () => {
    const plan = drainPlan(frame({
      "shop/web": [{ machine: here, volumes: 1, at: 1 }, { machine: here, at: 2 }],
    }), new Set(["shop"]), here);
    expect(plan?.preview).toEqual({ server: here, moves: ["shop/web"], stays: [] });
  });

  it("is null for a Server the frame doesn't hold", () => {
    expect(drainPlan(frame({}), new Set(), "c".repeat(32))).toBeNull();
  });
});

describe("cleanPlan and removePlan", () => {
  const volume = (machine: string, name: string) =>
    ({ kind: "docker_volume" as const, id: { machine_id: machine as MachineId, name: name } });

  it("a clean destroys the Namespace's running Services and every Volume it confirms, in a stable order", () => {
    const plan = cleanPlan(frame({
      "old/web": [{ machine: here }],
      "old/job": [{ machine: there, state: "exited" }],
      "shop/web": [{ machine: here }],
    }), "old", [volume(there, "old_b"), volume(here, "old_a")]);

    expect(plan.preview).toEqual({ namespace: "old", services: ["old/job", "old/web"], volumes: [`${here}/old_a`, `${there}/old_b`] });
    expect(plan.effects.map(({ kind, name }) => [kind, name])).toEqual([
      ["removes_service", "old/web"],
      ["deletes_volume", "on fra-1"],
      ["deletes_volume", "on fra-2"],
    ]);
    expect(plan.doomed).toEqual([
      { identity: volume(here, "old_a"), label: "on fra-1" },
      { identity: volume(there, "old_b"), label: "on fra-2" },
    ]);
  });

  it("a clean names each Volume by the Services that mount it and its Server, never by its Docker name", () => {
    const plan = cleanPlan(frame({
      "old/db": [{ machine: here, mounts: { old_vol_a: "/var/lib/postgresql" } }, { machine: there, mounts: { old_vol_a: "/data" } }],
      "old/backup": [{ machine: here, state: "exited", mounts: { old_vol_a: "/backup" } }],
    }), "old", [volume(here, "old_vol_a"), volume(there, "old_vol_a"), volume(here, "old_vol_b"), volume("c".repeat(32), "old_vol_c")]);

    expect(plan.effects.filter(({ kind }) => kind === "deletes_volume").map(({ name, node }) => [node, name])).toEqual([
      [`${here}/old_vol_a`, "used by backup at /backup, db at /var/lib/postgresql on fra-1"],
      [`${here}/old_vol_b`, "on fra-1"],
      [`${there}/old_vol_a`, "used by db at /data on fra-2"],
      [`${"c".repeat(32)}/old_vol_c`, "on a Server Cloud can't see"],
    ]);
  });

  it("a yes to one copy of a Volume doesn't cover the copy made again under its name", () => {
    const copy = (incarnation: string) => ({ kind: "docker_volume" as const, id: { machine_id: here as MachineId, name: "old_a", incarnation } });
    const asked = (incarnation: string) => cleanPlan(frame({}), "old", [copy(incarnation)]);
    const approved = asked("zfs:7:1");

    expect(operationDigest(asked("zfs:7:2"))).not.toEqual(operationDigest(approved));
    expect(operationDigest(asked("zfs:7:1"))).toEqual(operationDigest(approved));
    expect(approved.doomed.map(({ identity }) => identity)).toEqual([copy("zfs:7:1")]);
  });

  it("removing a Server always destroys the Server, and each Volume it confirms losing", () => {
    expect(removePlan(here, "fra-1", { verb: "remove", volumes: [] }).effects).toEqual([
      { kind: "removes_server", name: "fra-1", node: here, path: `servers/${here}` },
    ]);
    expect(removePlan(here, "fra-1", { verb: "remove", volumes: [volume(here, "data")] }).preview)
      .toEqual({ server: here, volumes: [`${here}/data`] });
  });

  it("forgetting a Server destroys the Server and each Volume whose only copy it holds", () => {
    const docker = "zz-production_vol-1";
    expect(removePlan(here, "fra-1", { verb: "forget", volumes: [volume(here, docker)] }, new Map([[docker, "data"]]))).toMatchObject({
      verb: "forget",
      preview: { server: here, volumes: [`${here}/${docker}`] },
      effects: [
        { kind: "removes_server", name: "fra-1" },
        { kind: "deletes_volume", name: "data", node: `${here}/${docker}` },
      ],
    });
  });

  it("a removal names each Volume it deletes as Ployz does, keeping the Docker name as its identity", () => {
    const docker = "shop-production_vol-1";
    const plan = removePlan(here, "fra-1", { verb: "remove", volumes: [volume(here, docker)] }, new Map([[docker, "cache-data"]]));
    expect(plan.effects[1]).toEqual({ kind: "deletes_volume", name: "cache-data", node: `${here}/${docker}`, path: `volumes/${here}/${docker}` });
  });

  it("a Volume's name is qualified only as far as it must be to be unique", () => {
    const owner = (docker: string, project: string, environment: string, volume: string) => ({ dockerName: docker, project, environment, volume });
    expect(volumeLabels([
      owner("a", "shop", "production", "cache-data"),
      owner("b", "shop", "production", "uploads"),
      owner("c", "shop", "staging", "uploads"),
      owner("d", "blog", "staging", "uploads"),
    ])).toEqual(new Map([["a", "cache-data"], ["b", "production/uploads"], ["c", "shop/staging/uploads"], ["d", "blog/staging/uploads"]]));
  });
});

describe("forgetLoses", () => {
  const elsewhere = "c".repeat(32);
  type Copy = { machine: string; name: string; plain?: boolean; role?: "writer" | "slot" | "switching"; slot?: "mirror" | "old_copy" };
  const copies = (volumes: Copy[]) => asTestDouble<RuntimeView>()({
    volumes: volumes.map(({ machine, name, plain, role, slot }) => ({
      id: { machine_id: machine, name },
      storage: plain ? { kind: "plain", driver: "local" } : { kind: "provisioned", role, slot_role: slot },
    })),
  });
  const names = (frame: RuntimeView) => forgetLoses(frame, here).map(({ id }) => `${id.machine_id === here ? "here" : id.machine_id}/${id.name}`).sort();

  it("loses each Volume whose writer is on the Server and has no mirror or writer on another Server", () => {
    expect(names(copies([
      { machine: here, name: "only", role: "writer" },
      { machine: here, name: "unreported" },
      { machine: here, name: "mid-switch", role: "switching" },
      { machine: here, name: "docker", plain: true },
      { machine: here, name: "mirrored", role: "writer" },
      { machine: there, name: "mirrored", role: "slot", slot: "mirror" },
      { machine: here, name: "older-daemon-mirror", role: "writer" },
      { machine: there, name: "older-daemon-mirror", role: "slot" },
      { machine: here, name: "moved", role: "writer" },
      { machine: elsewhere, name: "moved", role: "writer" },
      { machine: here, name: "switching-elsewhere", role: "writer" },
      { machine: there, name: "switching-elsewhere", role: "switching" },
      { machine: here, name: "old-copy-elsewhere", role: "writer" },
      { machine: there, name: "old-copy-elsewhere", role: "slot", slot: "old_copy" },
    ]))).toEqual(["here/docker", "here/mid-switch", "here/old-copy-elsewhere", "here/only", "here/switching-elsewhere", "here/unreported"]);
  });

  it("loses nothing for a mirror of a writer elsewhere, an Old copy, or a Volume on another Server", () => {
    expect(names(copies([
      { machine: here, name: "a-mirror", role: "slot", slot: "mirror" },
      { machine: there, name: "a-mirror", role: "writer" },
      { machine: here, name: "an-old-copy", role: "slot", slot: "old_copy" },
      { machine: there, name: "theirs", role: "writer" },
    ]))).toEqual([]);
  });

  it("never counts Ployz's own build cache as lost", () => {
    expect(names(copies([{ machine: here, name: "buildx_buildkit_ployz-0_state", plain: true }]))).toEqual([]);
  });

  it("loses the last mirror of a Volume whose writer is gone", () => {
    expect(names(copies([{ machine: here, name: "orphan", role: "slot", slot: "mirror" }]))).toEqual(["here/orphan"]);
  });

  it("loses a Docker volume even when another Server has one of the same name", () => {
    expect(names(copies([
      { machine: here, name: "data", plain: true },
      { machine: there, name: "data", plain: true },
      { machine: here, name: "managed-on-other", plain: true },
      { machine: there, name: "managed-on-other", role: "writer" },
    ]))).toEqual(["here/data", "here/managed-on-other"]);
  });
});

describe("setPlan", () => {
  const off = { acceptsIngress: false } as const;
  const web = (
    ingress: { here: readonly [boolean, string | null]; there: readonly [boolean, string | null] },
    thereMembership = "up",
    unanswered: string[] = [],
  ) => asTestDouble<RuntimeView>()({
    incomplete: [],
    machines: [
      { membership: "up", heard: unanswered.includes(here) ? "unanswered" : "answered", machine: { id: here, name: "fra-1", accepts_ingress: ingress.here[0], public_ip: ingress.here[1], runtime: { running_builds: 0 } } },
      { membership: thereMembership, heard: unanswered.includes(there) ? "unanswered" : "answered", machine: { id: there, name: "fra-2", accepts_ingress: ingress.there[0], public_ip: ingress.there[1], runtime: { running_builds: 0 } } },
    ],
    certificates: [{ hostname: "shop.example.com" }, { hostname: "api.example.com" }, { hostname: "shop.example.com" }],
  });

  it("turning web traffic off on the last Server that takes it removes every domain, once each, in a stable order", () => {
    for (const there of [[false, "203.0.113.2"], [true, null]] as const) {
      expect(setPlan(web({ here: [true, "203.0.113.1"], there }), here, off)).toEqual({
        subject: `server:${here}`,
        verb: "set",
        name: "fra-1",
        preview: { server: here, accepts_ingress: false },
        effects: [
          { kind: "removes_domain", name: "api.example.com", node: "api.example.com", path: "domains/api.example.com" },
          { kind: "removes_domain", name: "shop.example.com", node: "shop.example.com", path: "domains/shop.example.com" },
        ],
      });
    }
  });

  it("removes every domain when the only other Server that takes web traffic is offline or unknown", () => {
    for (const membership of ["down", "left", "unknown"]) {
      expect(setPlan(web({ here: [true, "203.0.113.1"], there: [true, "203.0.113.2"] }, membership), here, off)?.effects.map(({ name }) => name))
        .toEqual(["api.example.com", "shop.example.com"]);
    }
  });

  it("removes every domain when the only other Server that takes web traffic reads up but its daemon doesn't answer", () => {
    expect(setPlan(web({ here: [true, "203.0.113.1"], there: [true, "203.0.113.2"] }, "up", [there]), here, off)?.effects.map(({ name }) => name))
      .toEqual(["api.example.com", "shop.example.com"]);
  });

  it("removes nothing while another online Server with a public IP takes web traffic, or when this one serves none", () => {
    for (const membership of ["up", "suspect"]) {
      expect(setPlan(web({ here: [true, "203.0.113.1"], there: [true, "203.0.113.2"] }, membership), here, off)?.effects).toEqual([]);
    }
    expect(setPlan(web({ here: [false, "203.0.113.1"], there: [false, null] }), here, off)?.effects).toEqual([]);
    expect(setPlan(web({ here: [true, null], there: [false, null] }), here, off)?.effects).toEqual([]);
  });

  it("previews the whole change, so web off approves nothing else the change carries", () => {
    const frame = web({ here: [true, "203.0.113.1"], there: [false, null] });
    const digest = (change: ServerPolicyChange) => {
      const plan = setPlan(frame, here, change);
      return plan === null ? expect.fail("no plan") : operationDigest(plan);
    };
    expect(setPlan(frame, here, { ...off, acceptsBuilds: false, buildConcurrency: 2 })?.preview)
      .toEqual({ server: here, accepts_ingress: false, accepts_builds: false, build_concurrency: { action: "set", value: 2 } });
    const others: ReadonlyArray<ServerPolicyChange> = [
      { ...off, acceptsBuilds: false },
      { ...off, acceptsServices: false },
      { ...off, buildConcurrency: 2 },
      { ...off, buildConcurrency: "automatic" },
    ];
    expect(new Set([off, ...others].map(digest)).size).toBe(others.length + 1);
  });

  it("is null for a Server the frame doesn't hold", () => {
    expect(setPlan(web({ here: [true, "203.0.113.1"], there: [false, null] }), "c".repeat(32), off)).toBeNull();
  });
});

describe("nameLostVolumes", () => {
  it("names each lost volume by its Docker name when the Config Store can't be read, so the Server's answer still shows", async () => {
    const down = Layer.succeed(CloudStore, { open: Effect.fail(new ConfigStoreOpenFailure({ cause: "down" })) });
    const docker = "shop-production_vol-1";
    const named = await Effect.runPromise(nameLostVolumes("org", [{ kind: "docker_volume", id: { machine_id: here as MachineId, name: docker } }]).pipe(Effect.provide(down)));
    expect(named).toEqual([{ docker, name: docker }]);
  });

  it("names the readable Environments' volumes and says which Environment Ployz Cloud can't read", async () => {
    const store = asTestDouble<ConfigStore>()({
      read: async (_organization: string, query: { query: string; environment?: { project: string } }) => {
        if (query.query === "namespaces") {
          return { namespaces: [{ namespace: "p1-production", project: "p1", environment: "production" }, { namespace: "p3-production", project: "p3", environment: "production" }] };
        }
        if (query.environment?.project === "p3") throw new RpcError({ code: "internal", message: "The Config Store holds an unreadable Working State", details: null });
        return { volumes: [{ id: "1", name: "data" }] };
      },
    });
    const lost = (name: string) => ({ kind: "docker_volume" as const, id: { machine_id: here as MachineId, name } });
    const named = await Effect.runPromise(nameLostVolumes("org", [lost("p1-production_vol-1"), lost("p3-production_vol-9")])
      .pipe(Effect.provide(Layer.succeed(CloudStore, { open: Effect.succeed(store) }))));
    expect(named).toEqual([
      { docker: "p1-production_vol-1", name: "data", detail: "p1/production" },
      { docker: "p3-production_vol-9", name: "Unreadable volume", detail: "p3/production" },
    ]);
  });
});
