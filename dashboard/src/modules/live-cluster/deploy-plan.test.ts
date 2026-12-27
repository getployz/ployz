import type { ContainerObservation, EnvValue, Patch, RequestedServiceSpec, ResolvedServiceSpec, ServiceId } from "@ployz/sdk";
import type { AddedFromGithub, RuleSummary } from "@ployz/sdk/authority";
import type { Machine } from "@ployz/sdk/browser";
import { asTestDouble } from "#/lib/test-double";
import { editsTo, environmentId } from "@ployz/sdk/config";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { describe, expect, it } from "vitest";
import { bringsBackSettings, checkedOf, firstCopiesOf, needsLook, pinSpecs, prepare, ranOf, type Review, rollbacksToCheck, shippedNow } from "./deploy-plan";
import { Fleet, readNamespace } from "./live-cluster";
import { NO_RULES, type PushReview } from "./push-rules";

const DIGEST = `sha256:${"a".repeat(64)}`;

const spec = (image: string): RequestedServiceSpec => ({
  name: "web", mode: { mode: "replicated", replicas: 1 }, container: { image, pull_policy: "missing" },
} as RequestedServiceSpec);

describe("pinSpecs", () => {
  it("signs a tag only as that tag by the digest Cloud read", () => {
    const pinned = pinSpecs([spec("nginx:1.29")], [{ tag: "nginx:1.29", image: `nginx:1.29@${DIGEST}` }]);
    expect(pinned).toMatchObject({ ok: true, specs: [{ container: { image: `nginx:1.29@${DIGEST}` } }] });
  });

  it("refuses a pin that names another image, so Cloud can't swap what the passkey signs", () => {
    for (const image of [`attacker/nginx:1.29@${DIGEST}`, `nginx:1.29-evil@${DIGEST}`, `nginx:1.29@sha256:${"a".repeat(63)}`]) {
      expect(pinSpecs([spec("nginx:1.29")], [{ tag: "nginx:1.29", image }])).toMatchObject({ ok: false });
    }
  });

  it("signs a build only by the digest a build bound, never by its name", () => {
    expect(pinSpecs([spec(`ployz-build/web@${DIGEST}`)], [])).toMatchObject({ ok: true });
    expect(pinSpecs([spec("ployz-build/web:pending")], [])).toMatchObject({ ok: false });
  });

  it("refuses a tag Cloud didn't pin", () => {
    expect(pinSpecs([spec("nginx:1.29")], [])).toMatchObject({ ok: false });
  });
});

describe("firstCopiesOf", () => {
  const SERVER = "0".repeat(26);
  const mounting = (name: string, volume: string): RequestedServiceSpec => ({
    ...spec("postgres:17"), name,
    volumes: [{ reference: volume, source: { kind: "provisioned", name: volume, maximum_bytes: 1, labels: {}, birth: {
      namespace: "shop--prod", name: volume, made_at: 1, nonce: "n", first_on: SERVER,
    } } }],
  } as RequestedServiceSpec);

  it("names each new Volume as the Servers name it, so the drive leases the copy the birth starts", () => {
    expect(firstCopiesOf("shop--prod", [mounting("postgres", "postgres-data")], new Set())).toEqual({ "shop--prod_postgres-data": SERVER });
  });

  it("leaves out a running Service's Volumes, whose first copy exists wherever it moved since", () => {
    expect(firstCopiesOf("shop--prod", [mounting("postgres", "postgres-data")], new Set(["postgres"]))).toEqual({});
  });
});

describe("prepare", () => {
  const OWNER = "00000000-0000-4000-8000-000000000002";
  const password = { sealed: btoa("x".repeat(64)), scope: { service: OWNER }, key: "DB_PASSWORD" };
  const copy = (id: string, name: string, state: "running" | "exited", held: Readonly<Record<string, EnvValue>> = {}) => ({
    ...containerFixture("1".repeat(32), id.repeat(64)), namespace: "shop--prod",
    runtime: state === "running" ? { state, health: "not_configured" } : { state, code: 0 },
    resolved_spec: {
      ...spec("postgres:17"), service_id: id.repeat(32), name,
      container: {
        image: "postgres:17", pull_policy: "missing", environment: held,
        sealed_identity: { organization: "standalone", environment: environmentId("shop--prod"), service: OWNER },
      },
    },
  }) as ContainerObservation;

  it("names the Service whose secret a change opens, though only a stopped copy still holds it", async () => {
    const running = copy("b", "db", "running");
    const web = copy("a", "web", "running");
    delete running.resolved_spec.container.sealed_identity;
    delete web.resolved_spec.container.sealed_identity;
    const containers = [web, running, copy("b", "db", "exited", { DB_PASSWORD: password })];
    const machine = { call: async (command: string) => command === "list_containers" ? { containers } : {} } as Machine;
    const live = await readNamespace(new Fleet([{ id: "one", name: "one", region: null, machine, problem: null }], null), "shop--prod");
    const patch: Patch = { namespace: "shop--prod", services: {
      ["a".repeat(32) as ServiceId]: { edit: { name: "web", edits: [{ var: { key: "URL", from: null, to: { template: [password] } } }] } },
    } };
    const prepared = prepare(patch, live, []);
    expect(prepared.kind === "ready" ? prepared.lines : prepared).toContainEqual(
      { kind: "reads", service: { state: "running", name: "web", id: "a".repeat(12) }, owner: "db", keys: ["DB_PASSWORD"] });
  });

  it("starts a Service from GitHub by its first build, never as a version, and keeps it staged until then", async () => {
    const machine = { call: async (command: string) => command === "list_containers" ? { containers: [] } : {} } as Machine;
    const live = await readNamespace(new Fleet([{ id: "one", name: "one", region: null, machine, problem: null }], null), "shop--prod");
    const [web, api] = ["web", "api"].map((name) => ({ ...spec(`ployz-build/${name}:pending`), name })) as [RequestedServiceSpec, RequestedServiceSpec];
    const patch: Patch = { namespace: "shop--prod", new: [web, api, { ...spec("nginx:1.29"), name: "proxy" }] };
    const source = {
      repository: "acme/shop", repositoryId: 42, ownerId: 7, installationId: 1, branch: "main", rootDir: "/",
      build: { buildMethod: "dockerfile" as const, dockerfilePath: null, command: null },
    };
    const { ownerId: _, ...fromAnOlderRelease } = source;
    const prepared = prepare(patch, live, [], { web: source, api: fromAnOlderRelease });
    if (prepared.kind !== "ready") throw new Error(prepared.kind);
    expect(prepared.added).toMatchObject([{ spec: { name: "web" }, source: { repository: "acme/shop", owner_id: 7, branch: "main" } }]);
    expect(prepared.specs.map(({ name }) => name)).toEqual(["api", "proxy"]);
    expect(pinSpecs(prepared.specs, [])).toMatchObject({ ok: false });
    expect(shippedNow(patch, prepared.added).new?.map(({ name }) => name)).toEqual(["api", "proxy"]);
  });

  it("deploys a new Service past a silent Server, unless the rows an answering one holds show its name there", async () => {
    const [entry, silent] = ["1".repeat(32), "2".repeat(32)] as const;
    const ran = {
      ...copy("b", "api", "running"), container_id: "c".repeat(64), display_name: "api", created_at_unix_nanos: 1, machine_id: silent,
      runtime: { state: "running", health: "not_configured" }, effective_healthcheck: null, address: null, labels: {},
    };
    const reads = (frames: ReadonlyArray<object>) => {
      const machine = {
        call: async (command: string) => command === "list_containers" ? { containers: [] } : {},
        stream: async function* () { yield* frames; },
        close: async () => {},
      } as Machine;
      return readNamespace(new Fleet([
        { id: entry, name: "one", region: null, machine, problem: null },
        { id: silent, name: "two", region: null, machine: null, problem: "It didn't answer." },
      ], null), "shop--prod");
    };
    const known = [{ t: "snapshot", entry }, { t: "rows", at: "", ops: [{ op: "put", kind: "container", row: ran }] }, { t: "ready" }];
    const drafting = (name: string): Patch => ({ namespace: "shop--prod", new: [{ ...spec("nginx:1.29"), name }] });
    expect(prepare(drafting("web"), await reads(known), []).kind).toBe("ready");
    expect(prepare(drafting("api"), await reads(known), [])).toMatchObject({ kind: "conflicts", conflicts: [{ kind: { conflict: "unread" } }] });
    expect(prepare(drafting("web"), await reads(known.slice(0, 1)), []).kind).toBe("conflicts");
  });
});

describe("ranOf", () => {
  const WEB = "a".repeat(32) as ServiceId;
  const GONE = "b".repeat(32) as ServiceId;
  const reads = (image: string, silent = false) => {
    const containers = [{
      ...containerFixture("1".repeat(32), "a".repeat(64)), namespace: "shop--prod", rotation: "in",
      runtime: { state: "running", health: "not_configured" }, resolved_spec: { ...spec(image), service_id: WEB },
    }];
    const machine = { call: async (command: string) => command === "list_containers" ? { containers } : {} } as Machine;
    const off = { id: "two", name: "two", region: null, machine: null, problem: "It didn't answer." };
    return readNamespace(new Fleet([{ id: "one", name: "one", region: null, machine, problem: null }, ...(silent ? [off] : [])], null), "shop--prod");
  };
  const toImage = (to: string): Patch => ({ namespace: "shop--prod", services: { [WEB]: { edit: { name: "web", edits: [{ image: { from: "web:1", to } }] } } } });
  const started: Patch = { namespace: "shop--prod", new: [spec("web:2")] };
  const removed: Patch = { namespace: "shop--prod", services: { [GONE]: { remove: { name: "old" } } } };

  it.each([["an edit", toImage("web:2")], ["a new Service alone", started], ["a removal alone", removed]])(
    "answers %s every Server runs, and nothing while a Server is silent", async (_, staged) => {
      expect(ranOf(staged, await reads("web:2"))).toMatchObject(staged);
      expect(ranOf(staged, await reads("web:2", true))).toBeNull();
    });

  it("answers again for a later read, and for what is staged after it on the same read", async () => {
    const staged = toImage("web:2");
    expect(ranOf(staged, await reads("web:1"))).toBeNull();
    const live = await reads("web:2");
    expect(ranOf(staged, live)).toEqual(staged);
    expect(ranOf(toImage("web:3"), live)).toBeNull();
    expect(ranOf(staged, live)).toEqual(staged);
  });

  it("keeps a value set back while an earlier Deploy still replaces it, to deploy as well, and lets it go once that Deploy ended", async () => {
    const live = await reads("web:1");
    const sent = toImage("web:2");
    const back: Patch = { namespace: "shop--prod", services: { [WEB]: { edit: { name: "web", edits: [{ image: { from: "web:2", to: "web:1" } }] } } } };
    const landing = [sent];
    expect(ranOf(back, live, landing)).toBeNull();
    expect(prepare(back, live, [], {}, { handed: landing, landing })).toMatchObject({
      kind: "ready", specs: [{ container: { image: "web:1" } }], lines: [{ field: "image", from: "web:2", to: "web:1" }],
    });
    expect(ranOf(back, live, [])).toEqual(back);
    expect(prepare(back, live, [], {}, { handed: landing, landing: [] }).kind).toBe("nothing");

    const draft = (image: string): Patch => ({ namespace: "shop--prod", new: [spec(image)] });
    expect(ranOf(draft("web:1"), live, [draft("web:1"), draft("web:2")])).toBeNull();
    expect(prepare(draft("web:1"), live, [], {}, { handed: [], landing: [draft("web:2")] })).toMatchObject({ kind: "ready", specs: [{ container: { image: "web:1" } }] });
    expect(ranOf(draft("web:1"), live, [draft("web:1")])).toMatchObject(draft("web:1"));
  });
});

describe("bringsBackSettings", () => {
  const WEB = "a".repeat(32) as ServiceId;
  const ran = (image: string, environment: Readonly<Record<string, EnvValue>>) => ({
    ...spec(`ployz-build/web@sha256:${image.repeat(64)}`), service_id: WEB,
    container: { image: `ployz-build/web@sha256:${image.repeat(64)}`, pull_policy: "missing", environment },
  }) as ResolvedServiceSpec;
  const kept = [{ digest: DIGEST, spec: ran("1", { MODE: "old" }), signed: [], kept_at: 1, buildGone: false }];
  const back = (running: ResolvedServiceSpec, edits = editsTo(running, ran("1", { MODE: "old" }))) =>
    rollbacksToCheck({ namespace: "shop--prod", services: { [WEB]: { edit: { name: "web", edits } } } }).some((rollback) => bringsBackSettings(rollback, running, kept));

  it("tells a rollback that changes settings from one that changes only the build", () => {
    expect(back(ran("2", { MODE: "new" }))).toBe(true);
    expect(back(ran("2", { MODE: "old" }))).toBe(false);
  });

  it("leaves out a setting the person staged beside a rollback of the build", () => {
    const running = ran("2", { MODE: "old" });
    expect(back(running, editsTo(running, ran("1", { MODE: "old", NEW: "1" })))).toBe(false);
  });
});

describe("needsLook", () => {
  const WEB = "a".repeat(32) as ServiceId;
  const signs: Patch = { namespace: "shop--prod", services: { [WEB]: { edit: { name: "web", edits: [{ command: { from: [], to: ["serve"] } }] } } } };
  const ready = { kind: "ready", lines: [], files: [], specs: [spec("nginx:1.29")], added: [], turnsOn: null, removals: [], tags: [] } as const;
    const renews = { ok: true, summaries: [asTestDouble<RuleSummary>()({ source: { kind: "registry", repository: "ghcr.io/acme/web" } })], tooOld: [], silent: [] } as const;
  const plain: Review = { signs, staged: signs, prepared: ready, warnings: [], silent: [], running: new Set(["web"]) };
  const pinned = pinSpecs([], []);
  const off = (...held: string[]) => [{ name: "two", held: new Set(held) }];

  it("asks for the passkey at once only when nothing is wrong", () => {
    expect(needsLook(plain, checkedOf(plain, pinned, [], NO_RULES))).toBe(false);
    expect(needsLook(plain, checkedOf(plain, pinned, [], renews))).toBe(false);
    expect(needsLook(plain, checkedOf(plain, pinned, off("b".repeat(32)), NO_RULES))).toBe(false);
  });

  it.each<[string, Partial<Review>, Parameters<typeof checkedOf>[1], Parameters<typeof checkedOf>[2], PushReview?]>([
    ["a conflict", { prepared: { kind: "conflicts", conflicts: [] } }, pinned, []],
    ["nothing left to deploy", { prepared: { kind: "nothing" } }, pinned, []],
    ["another Service's secret", { warnings: [[{ kind: "said", text: "web will be able to read db's TOKEN." }]] }, pinned, []],
    ["a tag that can't be read", {}, { ok: false, why: "Couldn't read it." }, []],
    ["a silent Server that runs it", {}, pinned, off(WEB)],
    ["a removal alone, which no passkey confirms", { prepared: { ...ready, specs: [], removals: ["web"] } }, pinned, []],
    ["a Service everyone who can push will ship to", { prepared: { ...ready, added: [asTestDouble<AddedFromGithub>()({})] } }, pinned, []],
    ["a rule a silent Server misses", {}, pinned, [], { ...renews, silent: ["two"] }],
    ["a repository GitHub renamed", {}, pinned, [], { ...renews, summaries: [asTestDouble<RuleSummary>()({
      source: { kind: "github", repository: "acme/store", renamed_from: "acme/shop", branch: "main", workflow: "", builder: "", pinned: true },
    })] }],
    ["a discarded Service that stops deploying on push", {}, pinned, [], { ...renews, summaries: [asTestDouble<RuleSummary>()({ source: { kind: "registry", repository: "ghcr.io/acme/web" }, withdrawn: ["api"] })] }],
    ["a rule that can't be drafted", {}, pinned, [], { ok: false, why: "no" }],
  ])("shows Details first for %s", (_name, change, pins, known, push = NO_RULES) => {
    const review = { ...plain, ...change };
    expect(needsLook(review, checkedOf(review, pins, known, push))).toBe(true);
  });

  it("shows Details first for a rollback that brings settings back", () => {
    expect(needsLook(plain, checkedOf(plain, pinned, [], NO_RULES, ["web"]))).toBe(true);
  });
});
