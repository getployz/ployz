/**
 * Service placement as the dashboard previews it: Server pools, Require / Prefer / Avoid, Spread, Start on, and the
 * per-copy reasons a Deploy plan gives. Nothing here reaches the Config Store or a Server yet; the settings live in the
 * browser (`service-placement.store.ts`) and only development builds show them, so the UI can be judged before the
 * Engine takes the fields.
 */

export const PLACEMENT_PREVIEW = import.meta.env.DEV;

export type Spread = "spread" | "one";

/** A replicas row that names a pool: `eu@boat 3`. General rows stay the Store's own `replicas`. */
export type PoolRow = { readonly region: string; readonly pool: string; readonly count: number };

export type ServicePlacement = {
  readonly pooled: readonly PoolRow[];
  /** Every replica runs in a pool: the Store's own `replicas` rows are set aside. */
  readonly noGeneral: boolean;
  readonly require: readonly string[];
  readonly prefer: readonly string[];
  readonly avoid: readonly string[];
  readonly spread: Spread;
  /** A Server the first deploy starts the Service on; used once. */
  readonly startOn: string | null;
};

export const NO_PLACEMENT: ServicePlacement = { pooled: [], noGeneral: false, require: [], prefer: [], avoid: [], spread: "spread", startOn: null };

/** What the preview knows of a Server beyond its runtime row: its labels and free memory, from the kin fixture. */
type PreviewServer = { readonly pool?: string; readonly labels: readonly string[]; readonly freeGb: number };

const PREVIEW_SERVERS = new Map<string, PreviewServer>([
  ["np1-vm-1", { labels: ["zone=a"], freeGb: 7.3 }],
  ["np1-vm-2", { labels: ["zone=b"], freeGb: 13.8 }],
  ["np1-vm-3", { labels: ["zone=c"], freeGb: 2.0 }],
  ["db-1", { labels: ["disk=nvme"], freeGb: 31.2 }],
  ["boat-1", { pool: "boat", labels: [], freeGb: 7.6 }],
  ["boat-2", { pool: "boat", labels: [], freeGb: 7.6 }],
  ["boat-3", { pool: "boat", labels: [], freeGb: 7.6 }],
]);

export const initialPool = (server: string) => PREVIEW_SERVERS.get(server)?.pool ?? "";
export const serverLabels = (server: string) => PREVIEW_SERVERS.get(server)?.labels ?? [];
const freeOf = (server: string) => PREVIEW_SERVERS.get(server)?.freeGb ?? null;

export type PlanServer = {
  readonly name: string;
  readonly region: string;
  readonly pool: string;
  readonly acceptsServices: boolean;
};

export type PlanStep =
  | { readonly act: "keep" | "start" | "stop"; readonly server: string; readonly why: string | null }
  | { readonly act: "wait"; readonly server: null; readonly why: string };

const termMatches = (term: string, server: PlanServer, runsOn: (service: string) => readonly string[]) => {
  if (term.startsWith("server=")) return server.name === term.slice("server=".length);
  if (term.startsWith("service=")) return runsOn(term.slice("service=".length)).includes(server.name);
  return serverLabels(server.name).includes(term);
};

const termWord = (term: string) => term.startsWith("service=") ? term.slice("service=".length) : term;

/**
 * Where each copy of one Service goes, and the few words that say why. Spread first, one copy per Server before any
 * gets a second; then Prefer, then the most free memory. Require is hard and leaves copies waiting; Avoid is soft and
 * only loses when nothing else has room.
 */
export function planCopies({ servers, copies, rows, placement, isNew, runsOn }: {
  servers: readonly PlanServer[];
  /** The Servers its copies run on now, one entry per copy. */
  copies: readonly string[];
  rows: readonly PoolRow[];
  placement: ServicePlacement;
  isNew: boolean;
  runsOn: (service: string) => readonly string[];
}): PlanStep[] {
  const steps: PlanStep[] = [];
  const left = [...copies];
  const take = (server: string) => {
    const at = left.indexOf(server);
    if (at >= 0) left.splice(at, 1);
  };
  const matches = (term: string, server: PlanServer) => termMatches(term, server, runsOn);
  const avoided = (server: PlanServer) => placement.avoid.find((term) => matches(term, server)) ?? null;
  let startOn = isNew ? placement.startOn : null;
  for (const row of rows) {
    const bucket = servers.filter((server) => server.region === row.region && server.pool === row.pool && server.acceptsServices);
    const allowed = bucket.filter((server) => placement.require.every((term) => matches(term, server)));
    const placed: string[] = [];
    const here = left.filter((name) => bucket.some((server) => server.name === name));
    for (const name of here) {
      const server = bucket.find((entry) => entry.name === name);
      if (server === undefined || allowed.includes(server)) continue;
      take(name);
      steps.push({ act: "stop", server: name, why: `require ${placement.require.join(", ")}` });
    }
    const kept = here.filter((name) => allowed.some((server) => server.name === name && avoided(server) === null));
    for (const name of kept.slice(0, row.count)) {
      take(name);
      placed.push(name);
      steps.push({ act: "keep", server: name, why: null });
    }
    while (placed.length < row.count) {
      const candidates = allowed
        .filter((server) => placement.spread === "spread" || !placed.includes(server.name))
        .map((server) => ({
          server,
          count: placed.filter((name) => name === server.name).length,
          avoid: avoided(server) === null ? 0 : 1,
          prefer: placement.prefer.find((term) => matches(term, server)) ?? null,
          free: freeOf(server.name),
        }))
        .sort((a, b) => a.count - b.count || a.avoid - b.avoid || Number(b.prefer !== null) - Number(a.prefer !== null) || (b.free ?? 0) - (a.free ?? 0));
      const chosen = (startOn !== null ? candidates.find(({ server }) => server.name === startOn) : undefined) ?? candidates[0];
      if (chosen === undefined) {
        steps.push({ act: "wait", server: null, why: "next deploy or join" });
        placed.push("");
        continue;
      }
      const name = chosen.server.name;
      const reused = left.includes(name);
      take(name);
      placed.push(name);
      const tied = candidates.filter((entry) => entry.count === chosen.count && entry.avoid === chosen.avoid).length > 1;
      const why = startOn === name ? "start on"
        : chosen.avoid ? `avoid ${termWord(avoided(chosen.server) ?? "")} ignored, no other room`
        : row.pool ? `pool ${row.pool}`
        : chosen.prefer !== null ? `prefer ${chosen.prefer}`
        : tied && chosen.free !== null ? "most free memory" : null;
      startOn = null;
      steps.push({ act: reused ? "keep" : "start", server: name, why });
    }
  }
  for (const name of left) {
    const server = servers.find((entry) => entry.name === name);
    const term = server ? avoided(server) : null;
    steps.push({ act: "stop", server: name, why: term !== null ? `avoid ${termWord(term)}` : "fewer replicas" });
  }
  return steps;
}

/** A step as Details lists it: `Start boat-1 (pool boat)`. */
export function stepText(step: PlanStep) {
  if (step.act === "wait") return `1 waiting (${step.why})`;
  const verb = { keep: "Keep", start: "Start", stop: "Stop" }[step.act];
  return step.why === null ? `${verb} ${step.server}` : `${verb} ${step.server} (${step.why})`;
}

const samePlacement = (a: ServicePlacement, b: ServicePlacement) => JSON.stringify(a) === JSON.stringify(b);

/** Which field each Details row label stands for. */
export const PLACEMENT_FIELDS = new Map<string, keyof ServicePlacement>([
  ["Replicas", "pooled"], ["Require", "require"], ["Prefer", "prefer"], ["Avoid", "avoid"], ["Spread", "spread"], ["Start on", "startOn"],
]);

/** The settings a staged placement changes, as Details rows: label, before, after. `general` is the Store's rows. */
export function placementChanges(deployed: ServicePlacement, staged: ServicePlacement, general: readonly { region: string; count: number }[]) {
  if (samePlacement(deployed, staged)) return [];
  const list = (terms: readonly string[]) => terms.join(", ");
  const pools = ({ pooled, noGeneral }: ServicePlacement) => [
    ...(noGeneral ? [] : general.map(({ region, count }) => `${region} ${count}`)),
    ...pooled.map(({ region, pool, count }) => `${region} · ${pool} ${count}`),
  ].join(", ");
  const spread = (value: Spread) => value === "one" ? "One per server" : "Spread";
  const fields: { label: string; before: string; after: string }[] = [
    { label: "Replicas", before: pools(deployed), after: pools(staged) },
    { label: "Require", before: list(deployed.require), after: list(staged.require) },
    { label: "Prefer", before: list(deployed.prefer), after: list(staged.prefer) },
    { label: "Avoid", before: list(deployed.avoid), after: list(staged.avoid) },
    { label: "Spread", before: spread(deployed.spread), after: spread(staged.spread) },
    { label: "Start on", before: deployed.startOn ?? "", after: staged.startOn ?? "" },
  ];
  return fields.filter(({ before, after }) => before !== after);
}
