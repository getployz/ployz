import { createContext, createElement, use, useCallback, useLayoutEffect, useMemo, useRef, useSyncExternalStore, type ReactNode } from "react";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { useHydrated } from "@tanstack/react-router";
import { offlineServers, unconfirmedServers } from "#/modules/machines/server-status";
import { getCachedRuntimeSnapshot } from "#/modules/runtime/runtime-snapshot.queries";
import {
  getRuntimeRows,
  incompleteIdsOf,
  isIncompleteObservation,
  lensStatusOf,
  machinesOf,
  publishedOf,
  rowsOf,
  servicesOf,
  type RuntimeCollectionRow,
  type RuntimeRow,
  type RuntimeRowKind,
  type RuntimeStatusRow,
} from "#/modules/runtime/runtime.collection";

const CONNECTING: RuntimeStatusRow = { kind: "status", key: "status", status: { status: "connecting" }, at: null };
const EMPTY_ROWS: RuntimeCollectionRow[] = [];

const sameSet = (a: ReadonlySet<string>, b: ReadonlySet<string>) =>
  a.size === b.size && [...a].every((id) => b.has(id));

function useStableSet(next: ReadonlySet<string>): ReadonlySet<string> {
  const last = useRef(next);
  const stable = sameSet(last.current, next) ? last.current : next;
  useLayoutEffect(() => {
    last.current = stable;
  });
  return stable;
}

type RuntimeRowBucketKind = RuntimeRowKind | "status";
type RuntimeCollection = ReturnType<typeof getRuntimeRows>["collection"];

type RuntimeKindStore = {
  subscribe: (kind: RuntimeRowBucketKind, listener: () => void) => () => void;
  getSnapshot: (kind: RuntimeRowBucketKind) => RuntimeCollectionRow[];
};

const ALL_KINDS: readonly RuntimeRowBucketKind[] = ["status", "machine", "container", "volume", "certificate"];
const NOOP_SUBSCRIBE = () => () => {};

const sameRowList = (a: readonly RuntimeCollectionRow[], b: readonly RuntimeCollectionRow[]) =>
  a.length === b.length && a.every((row, index) => row === b[index]);

const kindStores = new WeakMap<RuntimeCollection, RuntimeKindStore>();

function getKindStore(collection: RuntimeCollection): RuntimeKindStore {
  const existing = kindStores.get(collection);
  if (existing) return existing;

  const buckets = new Map<RuntimeRowBucketKind, RuntimeCollectionRow[]>();
  const listeners = new Map<RuntimeRowBucketKind, Set<() => void>>();
  for (const kind of ALL_KINDS) {
    buckets.set(kind, EMPTY_ROWS);
    listeners.set(kind, new Set());
  }

  let activeListeners = 0;
  let subscription: { unsubscribe: () => void } | null = null;

  const rebuildKinds = (kinds: Iterable<RuntimeRowBucketKind>) => {
    const target = new Set(kinds);
    if (target.size === 0) return;
    const next = new Map<RuntimeRowBucketKind, RuntimeCollectionRow[]>();
    for (const kind of target) next.set(kind, []);
    for (const row of collection.values()) {
      const list = next.get(row.kind);
      if (list) list.push(row);
    }
    for (const [kind, list] of next) {
      const prev = buckets.get(kind) ?? EMPTY_ROWS;
      const resolved = list.length === 0 ? EMPTY_ROWS : list;
      if (sameRowList(prev, resolved)) continue;
      buckets.set(kind, resolved);
      for (const listener of listeners.get(kind) ?? []) listener();
    }
  };

  const ensureSubscribed = () => {
    if (subscription !== null) return;
    // Sync initial rows before attaching listener.
    rebuildKinds(ALL_KINDS);
    subscription = collection.subscribeChanges((changes) => {
      const touched = new Set<RuntimeRowBucketKind>();
      for (const change of changes) {
        if (change.value) touched.add(change.value.kind);
        if (change.previousValue) touched.add(change.previousValue.kind);
      }
      rebuildKinds(touched);
    });
  };

  const store: RuntimeKindStore = {
    subscribe: (kind, listener) => {
      ensureSubscribed();
      let set = listeners.get(kind);
      if (!set) {
        set = new Set();
        listeners.set(kind, set);
      }
      set.add(listener);
      activeListeners++;
      return () => {
        set.delete(listener);
        activeListeners--;
        if (activeListeners === 0 && subscription !== null) {
          subscription.unsubscribe();
          subscription = null;
        }
      };
    },
    getSnapshot: (kind) => {
      if (subscription === null) rebuildKinds([kind]);
      return buckets.get(kind) ?? EMPTY_ROWS;
    },
  };

  kindStores.set(collection, store);
  return store;
}

function seedRuntimeRowsIfCached(organizationSlug: string, scope: ReturnType<typeof useCollectionScope>) {
  const rows = getRuntimeRows(organizationSlug, scope);
  const cached = getCachedRuntimeSnapshot(scope.queryClient, organizationSlug);
  const seeded = cached !== undefined && cached !== null;
  if (seeded) rows.seed(cached);
  return { rows, seeded };
}

/** The Organization's rows of one kind, read directly from the runtime collection without SSR live-query stream hydration. */
function useRowsOf(organizationSlug: string, kind: RuntimeRowBucketKind, enabled = true): RuntimeCollectionRow[] {
  const { rows, seeded } = seedRuntimeRowsIfCached(organizationSlug, useCollectionScope());
  const hydrated = useHydrated();
  const store = getKindStore(rows.collection);
  const subscribe = useCallback(
    (listener: () => void) => (enabled ? store.subscribe(kind, listener) : NOOP_SUBSCRIBE()),
    [enabled, store, kind],
  );
  const getSnapshot = useCallback(
    () => (enabled ? store.getSnapshot(kind) : EMPTY_ROWS),
    [enabled, store, kind],
  );
  const getServerSnapshot = useCallback(
    () => (enabled && seeded ? store.getSnapshot(kind) : EMPTY_ROWS),
    [enabled, seeded, store, kind],
  );
  const data = useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot);
  return enabled && (hydrated || seeded) ? data : EMPTY_ROWS;
}

function useComputeRuntimeShared(organizationSlug: string, enabled: boolean) {
  const { rows } = seedRuntimeRowsIfCached(organizationSlug, useCollectionScope());
  const { collection } = rows;
  const hydrated = useHydrated();
  const statusRows = useRowsOf(organizationSlug, "status", enabled);
  const machineCollectionRows = useRowsOf(organizationSlug, "machine", enabled);
  const containerCollectionRows = useRowsOf(organizationSlug, "container", enabled);
  const volumeCollectionRows = useRowsOf(organizationSlug, "volume", enabled);
  const certificateCollectionRows = useRowsOf(organizationSlug, "certificate", enabled);

  const status = useMemo<RuntimeStatusRow>(() => {
    const [row] = statusRows;
    return row?.kind === "status" ? row : CONNECTING;
  }, [statusRows]);

  const machineRows = useMemo(() => rowsOf(machineCollectionRows, "machine"), [machineCollectionRows]);
  const containerRows = useMemo(() => rowsOf(containerCollectionRows, "container"), [containerCollectionRows]);
  const volumeCopies = useMemo(() => rowsOf(volumeCollectionRows, "volume"), [volumeCollectionRows]);
  const certificates = useMemo(() => rowsOf(certificateCollectionRows, "certificate"), [certificateCollectionRows]);
  const published = useMemo(() => publishedOf(containerRows), [containerRows]);
  const serviceRecords = useMemo(() => servicesOf(containerRows), [containerRows]);

  const incompleteIds = useMemo(() => {
    // SAFETY: each list holds only its own row kind.
    const rows = [...machineCollectionRows, ...containerCollectionRows, ...volumeCollectionRows, ...certificateCollectionRows] as RuntimeRow[];
    return incompleteIdsOf(rows);
  }, [machineCollectionRows, containerCollectionRows, volumeCollectionRows, certificateCollectionRows]);

  const machines = useMemo(
    () => machinesOf(machineRows, containerRows, status.at ?? ""),
    [machineRows, containerRows, status.at],
  );

  const lensStatus = lensStatusOf(status.status);

  const evidence = useMemo(() => ({
    status,
    lensStatus,
    certificates,
    published,
    incompleteIds,
    volumeCopies,
    machines,
  }), [status, lensStatus, certificates, published, incompleteIds, volumeCopies, machines]);

  const rawOffline = useMemo(() => offlineServers(machines), [machines]);
  const rawUnconfirmed = useMemo(() => unconfirmedServers(machines), [machines]);
  const offline = useStableSet(rawOffline);
  const unconfirmed = useStableSet(rawUnconfirmed);

  const unreachableReason = status.status.status === "unreachable" ? status.status.reason
    : status.status.status === "needs_upgrade" ? "needs_upgrade" as const : null;
  const noServers = lensStatus === "no_connection" || (lensStatus === "observed" && machines.length === 0);
  const incomplete = isIncompleteObservation(incompleteIds);
  const unreadMachines = incompleteIds.machines.length;
  const isLoading = hydrated && collection.status !== "ready";

  const lens = useMemo(() => ({
    machines,
    /** The Servers that read Offline; their containers are as they last reported them. */
    offline,
    unconfirmed,
    /** Cloud knows the Organization has no Server to run anything: none connected, or none observed. */
    noServers,
    status: lensStatus,
    /** Why Cloud can't watch the Cluster, while it can't. */
    unreachableReason,
    incomplete,
    /** How many Machines the observation named and couldn't read. */
    unreadMachines,
    /** When the evidence shown was current; kept when the connection drops, null before any. */
    observedAt: status.at,
    /** Each managed Volume copy the Servers reported, with its role. */
    volumeCopies,
    isLoading,
  }), [machines, offline, unconfirmed, noServers, lensStatus, unreachableReason, incomplete, unreadMachines, status.at, volumeCopies, isLoading]);

  return useMemo(() => ({
    organizationSlug,
    status,
    containerRows,
    serviceRecords,
    evidence,
    lens,
  }), [organizationSlug, status, containerRows, serviceRecords, evidence, lens]);
}

type RuntimeSharedValue = ReturnType<typeof useComputeRuntimeShared>;
const RuntimeSharedContext = createContext<RuntimeSharedValue | null>(null);

/**
 * Computes the 5 runtime live queries once per Organization so every caller of `useRuntimeLens`,
 * `useRuntimeEvidence`, `useRuntimeContainers`, and `useRuntimeServiceRecords` shares the same memoized
 * references instead of mounting duplicate live queries.
 */
export function RuntimeEvidenceProvider({ organizationSlug, children }: { organizationSlug: string; children: ReactNode }) {
  const shared = useComputeRuntimeShared(organizationSlug, true);
  return createElement(RuntimeSharedContext, { value: shared }, children);
}

function useMatchedShared(organizationSlug: string): RuntimeSharedValue | null {
  const provided = use(RuntimeSharedContext);
  return provided?.organizationSlug === organizationSlug ? provided : null;
}

/** The status row: where Cloud's stream stands, and when the rows shown were current. */
export function useRuntimeHubStatus(organizationSlug: string): RuntimeStatusRow {
  const shared = useMatchedShared(organizationSlug);
  const [row] = useRowsOf(organizationSlug, "status", shared === null);
  if (shared !== null) return shared.status;
  return row?.kind === "status" ? row : CONNECTING;
}

/** The Container rows, the source Services, published hostnames and per-Server counts derive from. */
export function useRuntimeContainers(organizationSlug: string) {
  const shared = useMatchedShared(organizationSlug);
  const rows = useRowsOf(organizationSlug, "container", shared === null);
  return useMemo(
    () => shared !== null ? shared.containerRows : rowsOf(rows, "container"),
    [shared, rows],
  );
}

/** The Services the Container rows make up. */
export function useRuntimeServiceRecords(organizationSlug: string) {
  const shared = useMatchedShared(organizationSlug);
  const rows = useRowsOf(organizationSlug, "container", shared === null);
  return useMemo(
    () => shared !== null ? shared.serviceRecords : servicesOf(rowsOf(rows, "container")),
    [shared, rows],
  );
}

/** The direct runtime fields: they don't imply DNS publication, route binding, certificate use or service health. */
export function useRuntimeEvidence(organizationSlug: string) {
  const shared = useMatchedShared(organizationSlug);
  const fallback = useComputeRuntimeShared(organizationSlug, shared === null);
  return (shared ?? fallback).evidence;
}

export function useRuntimeLens(organizationSlug: string) {
  const shared = useMatchedShared(organizationSlug);
  const fallback = useComputeRuntimeShared(organizationSlug, shared === null);
  return (shared ?? fallback).lens;
}
