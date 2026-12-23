/**
 * The page shows what it signs, whatever the change. Each field of a full spec is changed alone, and what the passkey
 * would answer is held against the text on screen: another answer needs another text, and the same answer needs the same.
 */
import type { Patch, PatchEdit, RequestedServiceSpec } from "@ployz/sdk";
import { editsTo, environmentId } from "@ployz/sdk/config";
import { beforeAll, describe, expect, test, vi } from "vitest";
import { digest, full, MACHINES, NAMESPACE, otherForms, uuid, type Side } from "./testing/full-spec.ts";
import type { DeployRequest } from "./request.ts";
import { asRunning, live, look, running, TERMS, type Look, type Seen } from "./testing/screen.ts";

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type Path = readonly (string | number)[];

beforeAll(() => {
  vi.useFakeTimers({ now: 1_750_000_000_000 });
  vi.spyOn(crypto, "getRandomValues").mockImplementation((array) => array);
});

const json = (value: unknown) => JSON.parse(JSON.stringify(value)) as Json;
const get = (value: Json | undefined, path: Path): Json | undefined => path.reduce<Json | undefined>((held, key) => typeof held === "object" && held !== null ? (held as Record<string, Json>)[key] : undefined, value);

/** `value` with what's at `path` set to `to`, or left out. */
function put(value: Json, [key, ...rest]: Path, to: Json | undefined): Json {
  if (key === undefined) return to ?? null;
  const copy = structuredClone(value) as Record<string, Json>;
  const next = rest.length === 0 ? to : put(copy[key] ?? null, rest, to);
  if (next !== undefined) copy[key] = next;
  else if (Array.isArray(copy)) copy.splice(Number(key), 1);
  else delete copy[key];
  return copy as Json;
}

/** Every place in `value`, from its fields down to each single value. */
const places = (value: Json, at: Path = []): Path[] => [
  ...at.length === 0 ? [] : [at],
  ...typeof value === "object" && value !== null ? Object.keys(value).flatMap((key) => places((value as Record<string, Json>)[key] ?? null, [...at, Array.isArray(value) ? Number(key) : key])) : [],
];

const SIDES: readonly Side[] = [0, 1];
const [ONE, OTHER] = SIDES.map((side) => json(full(side))) as [Json, Json];
const FORMS = otherForms(1).map(([path, form]) => [path.split("."), json(form)] as const);

/** Two whole specs that differ in every value under `under`. */
type Pair = { readonly under: Path; readonly one: Json; readonly other: Json };
/** The full spec, then it again in each form it can't hold beside its own. */
const PAIRS: readonly Pair[] = [{ under: [], one: ONE, other: OTHER }, ...FORMS.map(([under], at) => {
  const [one, other] = SIDES.map((side) => put([ONE, OTHER][side] ?? null, under, json(otherForms(side)[at]?.[1]))) as [Json, Json];
  return { under, one, other };
})];

/** What stands at `path` in each other item of the list it's inside, on both sides. */
const siblings = (path: Path, { one, other }: Pair) => path.flatMap((key, at) => {
  const list = get(one, path.slice(0, at));
  return !Array.isArray(list) ? [] : list.flatMap((_, next) => next === key ? [] : [one, other].flatMap((side) => get(side, path.with(at, next)) ?? []));
});

/** Every value to try at `path`: the other side's, a sibling's, none, a dash, one more in a list, a renamed key, and each other form. */
function values(path: Path, pair: Pair): (Json | undefined)[] {
  const was = get(pair.one, path);
  const other = get(pair.other, path);
  return [
    ...other === undefined ? [] : [other], undefined, null,
    ...typeof was === "string" ? [`${was}x`, "-", ["-"]] : [],
    ...typeof was === "boolean" ? [!was] : [],
    ...typeof was === "number" ? [was + 7] : [],
    ...Array.isArray(was) && Array.isArray(other) ? [[], [...was, ...other]] : [],
    ...typeof was === "object" && was !== null && !Array.isArray(was) ? [{}, Object.fromEntries(Object.entries(was).map(([key, value]) => [`${key}x`, value]))] : [],
    ...path.at(-1) === "scope" ? ["shared", { service: uuid(7) }] : [],
    ...siblings(path, pair), ...FORMS.filter(([at]) => at.join() === path.join()).map(([, form]) => form),
  ];
}

const named = (path: Path) => path.join(".").replace(/\.\d+(?=\.|$)/gu, ".#");
/** A Sealed value's own bytes. No one can read them, so the page says only that a secret stands there. */
const isCiphertext = (path: Path) => path.at(-1) === "sealed";

/** One change to the full spec, and what the page made of it. */
type Tried = { readonly path: Path; readonly value: Json | undefined; readonly seen: Seen };

/**
 * Every spec one change away from the first of `pair`, looked at through `ask`. Of the places no change was shown
 * for, alone or with what holds it, `refused` are those the page turned down and `uncarried` those no request can change.
 */
function tryAll(ask: (spec: RequestedServiceSpec) => Look | null, pair: Pair) {
  const { one, under } = pair;
  const tried: Tried[] = [];
  const swapped = new Set<string>();
  const turnedDown = new Set<string>();
  const all = places(one).filter((path) => under.every((key, at) => path[at] === key));
  for (const path of all) {
    for (const value of values(path, pair)) {
      const spec = put(one, path, value);
      if (JSON.stringify(spec) === JSON.stringify(one)) continue;
      const seen = ask(spec as unknown as RequestedServiceSpec);
      if (seen === null) continue;
      if ("refused" in seen) {
        turnedDown.add(named(path));
        continue;
      }
      tried.push({ path, value, seen });
      for (const inside of places(get(one, path) ?? null).map((rest) => [...path, ...rest])) {
        if (JSON.stringify(get(spec, inside)) !== JSON.stringify(get(one, inside))) swapped.add(named(inside));
      }
    }
  }
  const shown = new Set(tried.map(({ path }) => named(path)));
  const missed = [...new Set(all.map(named))].filter((path) => !shown.has(path) && !swapped.has(path));
  return { tried, refused: missed.filter((path) => turnedDown.has(path)), uncarried: missed.filter((path) => !turnedDown.has(path)) };
}

/** What's wrong between two readings of specs that differ, or null. */
function wrong(one: Seen, two: Seen): string | null {
  if (one.bundle !== two.bundle) return one.signed === two.signed ? "signed, and not shown" : null;
  if (one.signed !== two.signed) return "shown as signed, and not signed";
  return one.specs !== two.specs && one.unsigned === two.unsigned ? "sent, and not shown" : null;
}

const said = ({ path, value }: Pick<Tried, "path" | "value">, what: string) => `${path.join(".")} = ${JSON.stringify(value) ?? "left out"}: ${what}`;

/** Each pair at one place, and each change against `start`, where the screen and the signature disagree. */
function disagreements(tried: readonly Tried[], start: Seen): string[] {
  const byPlace = Map.groupBy(tried, ({ path }) => path.join("."));
  return [...byPlace.values()].flatMap((all) => all.flatMap((one, at) => [
    start, ...all.slice(at + 1).map(({ seen }) => seen),
  ].flatMap((seen) => {
    const why = isCiphertext(one.path) ? null : wrong(one.seen, seen);
    return why === null ? [] : [said(one, why)];
  })));
}

const askNew = (spec: RequestedServiceSpec): Look => look({ patch: { namespace: NAMESPACE, new: [spec] } as Patch }, live([]));

const ID = "9d97f757686a4c46b0a1eee2452ba21b";
const RUNNING = asRunning(full(0) as unknown as RequestedServiceSpec, ID);
/** Changed in each edit, as rollout settings go only with a change that starts a copy. */
const ALONG: PatchEdit = { var: { key: "ALONG", from: null, to: "1" } };

type Names<Union> = Union extends unknown ? keyof Union : never;
/** Where each edit a request can hold lands in a spec. The types ask for every edit. */
const EDITS: Readonly<Record<Names<PatchEdit>, string>> = {
  image: "container.image", command: "container.command", entrypoint: "container.entrypoint", var: "container.environment",
  sealed_identity: "container.sealed_identity", healthcheck: "container.healthcheck", resources: "container.resources", restart: "container.restart",
  stop_timeout: "container.stop_timeout_secs", stop_signal: "container.stop_signal", replicas: "mode", placement: "placement", ports: "ports",
  pre_deploy: "pre_deploy", update: "update", config: "configs", config_mounts: "container.config_mounts",
};

const isEdited = (path: string) => Object.values(EDITS).some((place) => `${path}.`.startsWith(`${place}.`));

const asking = (edits: readonly PatchEdit[]) => ({ patch: { namespace: NAMESPACE, services: { [ID]: { edit: { name: "full", edits } } } } as unknown as Patch });

function askEdit(spec: RequestedServiceSpec): Look | null {
  let edits: PatchEdit[];
  try {
    edits = editsTo(RUNNING, asRunning(spec, ID));
  } catch {
    // No request can carry it: a change to a Volume or a mount, or a spec the Engine doesn't take.
    return null;
  }
  const request = asking([...edits, ALONG]);
  const seen = look(request, live([running(RUNNING)]));
  if ("refused" in seen) return seen;
  const [[signed]] = JSON.parse(seen.specs) as [[RequestedServiceSpec]];
  // A copy an earlier try already moved says nothing of what this one changes.
  expect(look(request, live([running(asRunning(signed, ID)), running(RUNNING, 1)])), JSON.stringify(edits)).toEqual(seen);
  return seen;
}

describe.each(PAIRS.map((pair) => [pair.under.length === 0 ? "every field" : `${named(pair.under)} as ${JSON.stringify(get(pair.one, pair.under)).slice(0, 40)}`, pair] as const))(
  "%s, changed alone, reads as what it signs", (_, pair) => {
    /** What the page makes of the spec before any change, so one it turns down can't pass for a quiet one. */
    const before = (ask: typeof askEdit): Seen => {
      const start = ask(pair.one as unknown as RequestedServiceSpec);
      if (start === null || "refused" in start) throw new Error(start?.refused ?? "No request can carry it.");
      return start;
    };

    test("on a new Service", () => {
      const { tried, refused, uncarried } = tryAll(askNew, pair);
      expect(disagreements(tried, before(askNew))).toEqual([]);
      expect({ refused, uncarried }).toEqual({ refused: [], uncarried: [] });
    });

    test.runIf(isEdited(named(pair.under)) || pair.under.length === 0)("on a running Service", () => {
      const { tried, refused, uncarried } = tryAll(askEdit, pair);
      expect(disagreements(tried, before(askEdit))).toEqual([]);
      expect({ refused, uncarried: uncarried.filter(isEdited) }).toEqual({ refused: [], uncarried: [] });
    });
  },
);

const small = (name: string, more: object = {}) => ({
  name, mode: { mode: "replicated", replicas: 1 }, container: { image: `nginx:1${digest("1")}`, pull_policy: "missing", restart: { name: "always" } }, ...more,
}) as unknown as RequestedServiceSpec;

/** An edit of each kind that says a field was the other side's and is now what every copy already runs. */
const UNTRUE = editsTo(asRunning(Object.values(EDITS).map((place) => place.split(".")).reduce<Json>((spec, path) => put(spec, path, get(OTHER, path)), ONE) as unknown as RequestedServiceSpec, ID), RUNNING);
const kindOf = (edit: PatchEdit) => Object.keys(edit)[0] ?? "";

describe("what a request says a field was is never believed", () => {
  test("for every kind of edit", () => {
    expect([...new Set(UNTRUE.map(kindOf))].sort()).toEqual(Object.keys(EDITS).sort());
  });

  /** Two Services that own the secrets the other side holds, neither of which `full` opens. */
  const owners = [3, 4].map((digit) => {
    const own = { sealed: Buffer.alloc(48, 6).toString("base64"), scope: { service: uuid(digit) }, key: "OTHER" };
    const container = { ...small("").container, environment: { OTHER: own }, sealed_identity: { organization: "ada", environment: environmentId(NAMESPACE), service: uuid(digit) } };
    return { own, copy: running(asRunning(small(`owner-${digit}`, { container }), `${digit}`.repeat(32))) };
  });
  const now = live([running(RUNNING), ...owners.map(({ copy }) => copy)]);
  const borrows = owners.map(({ own }, at): PatchEdit => ({ var: { key: `BORROWED_${at}`, from: null, to: { template: [own] } } } as unknown as PatchEdit));

  test.each(UNTRUE.map((edit) => [JSON.stringify(edit).slice(0, 60), edit] as const))("%s", (_, untrue) => {
    const honest = look(asking(borrows), now);
    expect(honest).toMatchObject({ checks: expect.stringMatching(/Reads owner-3's secrets[^]*Reads owner-4's secrets/u) });
    expect(look(asking([untrue, ...borrows]), now)).toEqual(honest);

    const [kind, change] = Object.entries(untrue)[0] as [string, { readonly from: unknown }];
    expect(look(asking([{ [kind]: { ...change, to: change.from } } as unknown as PatchEdit, ...borrows]), now)).toEqual({ refused: expect.stringMatching(/^This doesn't fit what your Servers run now: .* isn't what the request says it is now\.$/u) });
  });

  test("a secret only one copy held is named for the rest", () => {
    const [{ own }] = owners as [(typeof owners)[number]];
    const template = { template: [own] };
    const held = { ...RUNNING, container: { ...RUNNING.container, environment: { ...RUNNING.container.environment, OLD: template } } } as unknown as typeof RUNNING;
    const edits = [{ var: { key: "OLD", from: template, to: null } }, { var: { key: "NEW", from: null, to: template } }] as unknown as PatchEdit[];
    expect(look(asking(edits), live([running(held), running(RUNNING, 1), ...owners.map(({ copy }) => copy)]))).toMatchObject({ checks: expect.stringContaining("Reads owner-3's secrets") });
  });
});

const [A, B] = MACHINES.map(({ id }) => id) as [string, string];
const holding = (name: string) => small(name, {
  volumes: [{ reference: "data", source: { kind: "provisioned", name: "data", maximum_bytes: 1024 ** 3, labels: {} } }],
  mounts: [{ volume: "data", target: "/data", read_only: false, no_copy: false, subpath: null }],
});
const removing = (...names: string[]) => Object.fromEntries(names.map((name, at) => [`${at + 1}`.repeat(32), { remove: { name } }]));

/** Two requests for each part one has, alike but for that part. The types ask for every part. */
const PARTS: {
  readonly [Part in Exclude<keyof DeployRequest, "kind" | "cluster" | "servers" | "members" | "patch"> | keyof Patch]-?: readonly [Partial<DeployRequest>, Partial<DeployRequest>]
} = (() => {
  const patch = (more: object) => ({ patch: { namespace: NAMESPACE, new: [small("api")], ...more } as Patch });
  const tagged = patch({ new: [{ ...small("api"), container: { ...small("api").container, image: "nginx:1" } }] });
  return {
    namespace: [patch({}), patch({ namespace: "shop--staging" })],
    new: [patch({}), patch({ new: [small("api"), small("job")] })],
    services: [patch({ services: removing("web") }), patch({ services: removing("web", "db") })],
    pins: [{ ...tagged, pins: { "nginx:1": `nginx:1${digest("2")}` } }, { ...tagged, pins: { "nginx:1": `nginx:1${digest("3")}` } }],
    first_on: [{ ...patch({ new: [holding("store")] }), first_on: { data: A } }, { ...patch({ new: [holding("store")] }), first_on: { data: B } }],
  };
})();

const NOW = live(["web", "db"].map((name, at) => running(asRunning(small(name), `${at + 1}`.repeat(32)))));
function seen(request: Partial<DeployRequest>): Seen {
  const found = look(request as DeployRequest, NOW);
  if ("refused" in found) throw new Error(found.refused);
  return found;
}

test.each(Object.entries(PARTS))("a request's %s reads as what it does", (_, [one, two]) => {
  const [first, second] = [seen(one), seen(two)];
  expect(first.specs + first.bundle).not.toBe(second.specs + second.bundle);
  expect(wrong(first, second)).toBeNull();
});

test("a statement holds nothing of a request but the Namespace, the Service and its spec", () => {
  const [one, two] = [seen(PARTS.namespace[0]), seen({ patch: { namespace: "shop--staging", new: [holding("job")] } as unknown as Patch, first_on: { data: B } })];
  const moved = (first: string, second: string) => {
    const [was, now] = [first, second].map((text) => JSON.parse(text) as Record<string, unknown>) as [Record<string, unknown>, Record<string, unknown>];
    return [...new Set([...Object.keys(was), ...Object.keys(now)])].filter((key) => JSON.stringify(was[key]) !== JSON.stringify(now[key])).sort();
  };
  expect(moved(one.statements[0]!, two.statements[0]!)).toEqual(["digest", "namespace", "service"]);
  expect(moved(one.bundle, two.bundle)).toEqual(["environment", "steps"]);
  expect(JSON.parse(one.bundle)).toMatchObject({ cluster: TERMS.cluster, operation: TERMS.operation });
});
