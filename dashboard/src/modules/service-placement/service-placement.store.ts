import { useCallback, useMemo, useSyncExternalStore } from "react";
import { Option, Schema } from "effect";
import { readStored, writeStored } from "#/hooks/use-stored-state";
import { initialPool, NO_PLACEMENT, PLACEMENT_FIELDS, type ServicePlacement } from "./service-placement";

/**
 * The preview's placement settings, kept in this browser per Organization: each Server's pool, and per Service what is
 * staged and what the last Deploy took. Keys are `environmentId/serviceId`.
 */
export type PlacementPreview = {
  readonly pools: Readonly<Record<string, string>>;
  readonly staged: Readonly<Record<string, ServicePlacement>>;
  readonly deployed: Readonly<Record<string, ServicePlacement>>;
};

const EMPTY: PlacementPreview = { pools: {}, staged: {}, deployed: {} };
const storageKey = (org: string) => `ployz:placement-preview:${org}`;
const cache = new Map<string, PlacementPreview>();
const listeners = new Set<() => void>();

const Terms = Schema.Array(Schema.String);
const Placement = Schema.Struct({
  pooled: Schema.Array(Schema.Struct({ region: Schema.String, pool: Schema.String, count: Schema.Number })),
  noGeneral: Schema.Boolean,
  require: Terms, prefer: Terms, avoid: Terms,
  spread: Schema.Literals(["spread", "one"]),
  startOn: Schema.NullOr(Schema.String),
});
const decodePreview = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({
  pools: Schema.Record(Schema.String, Schema.String),
  staged: Schema.Record(Schema.String, Placement),
  deployed: Schema.Record(Schema.String, Placement),
})));

function read(org: string): PlacementPreview {
  const known = cache.get(org);
  if (known !== undefined) return known;
  const value = Option.getOrElse(decodePreview(readStored(storageKey(org))), () => EMPTY);
  cache.set(org, value);
  return value;
}

function write(org: string, change: (state: PlacementPreview) => PlacementPreview) {
  const next = change(read(org));
  cache.set(org, next);
  writeStored(storageKey(org), JSON.stringify(next));
  for (const listener of listeners) listener();
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  const onStorage = (event: StorageEvent) => {
    if (!event.key?.startsWith("ployz:placement-preview:")) return;
    cache.delete(event.key.slice("ployz:placement-preview:".length));
    listener();
  };
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
};

export const placementKey = (environmentId: string, serviceId: string) => `${environmentId}/${serviceId}`;

export function usePlacementPreview(org: string) {
  const state = useSyncExternalStore(subscribe, () => read(org), () => EMPTY);
  const poolOf = useCallback((server: string) => state.pools[server] ?? initialPool(server), [state.pools]);
  return useMemo(() => ({
    state,
    poolOf,
    deployedOf: (key: string) => state.deployed[key] ?? NO_PLACEMENT,
    placementOf: (key: string) => state.staged[key] ?? state.deployed[key] ?? NO_PLACEMENT,
    setPool: (server: string, pool: string) => write(org, (prev) => ({ ...prev, pools: { ...prev.pools, [server]: pool } })),
    stage: (key: string, placement: ServicePlacement) => write(org, (prev) => {
      const { [key]: _, ...staged } = prev.staged;
      const same = JSON.stringify(placement) === JSON.stringify(prev.deployed[key] ?? NO_PLACEMENT);
      return { ...prev, staged: same ? staged : { ...staged, [key]: placement } };
    }),
    revert: (key: string, label: string) => write(org, (prev) => {
      const staged = prev.staged[key];
      if (staged === undefined) return prev;
      const deployed = prev.deployed[key] ?? NO_PLACEMENT;
      const field = PLACEMENT_FIELDS.get(label);
      const next = field === undefined ? deployed
        : field === "pooled" ? { ...staged, pooled: deployed.pooled, noGeneral: deployed.noGeneral }
        : { ...staged, [field]: deployed[field] };
      const { [key]: _, ...rest } = prev.staged;
      return { ...prev, staged: JSON.stringify(next) === JSON.stringify(deployed) ? rest : { ...rest, [key]: next } };
    }),
    discard: (key: string) => write(org, (prev) => {
      const { [key]: _, ...staged } = prev.staged;
      return { ...prev, staged };
    }),
    commit: (environmentId: string) => write(org, (prev) => {
      const prefix = `${environmentId}/`;
      const mine = Object.entries(prev.staged).filter(([key]) => key.startsWith(prefix));
      return {
        ...prev,
        staged: Object.fromEntries(Object.entries(prev.staged).filter(([key]) => !key.startsWith(prefix))),
        deployed: { ...prev.deployed, ...Object.fromEntries(mine.map(([key, value]) => [key, { ...value, startOn: null }])) },
      };
    }),
  }), [org, state, poolOf]);
}

export type PlacementPreviewApi = ReturnType<typeof usePlacementPreview>;
