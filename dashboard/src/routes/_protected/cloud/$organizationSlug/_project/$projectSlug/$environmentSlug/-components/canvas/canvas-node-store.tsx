import {
  createContext,
  use,
  useEffect,
  useLayoutEffect,
  useState,
  useSyncExternalStore,
  type ComponentPropsWithoutRef,
  type ReactNode,
} from "react";
import { replaceEqualDeep, useQuery } from "@tanstack/react-query";
import { useHydrated, useNavigate, useRouter } from "@tanstack/react-router";
import {
  ENVIRONMENT_RESOURCE_ROUTE_TO,
  ENVIRONMENT_SERVICE_ROUTE_TO,
  type EnvironmentRouteParams,
} from "#/lib/environment-routes";
import { isNeedsProduction } from "#/modules/billing/billing";
import { sameEnvironmentRef } from "#/modules/config-store/environment-ref";
import { usePendingMarks, type Mark, type NodeKind } from "#/modules/config-store/store-pending";
import { domainsQuery, useCachedStoreView } from "#/modules/config-store/store-view.queries";
import { environmentCrashesQueryOptions } from "#/modules/metrics/metrics.queries";
import { environmentUptimeQueryOptions, useUptimeEnabled } from "#/modules/uptime/uptime.queries";
import { placesQuery, type VolumePlaces } from "#/modules/volumes/volumes.queries";
import { containerTrouble, LOOP_QUIET_MS, TROUBLE_WINDOW_MS, type ContainerTrouble } from "./node-status";
import { type DomainRow, type EnvironmentRef } from "#/modules/config-store/store-view-types";

const NO_DOMAINS: readonly DomainRow[] = [];
const LOADING_PLACES: VolumePlaces = { status: "loading" };
const EMPTY_PLACES: VolumePlaces = { status: "read", places: null };

type PendingMaps = {
  renamed: Record<NodeKind, Map<string, string>>;
  leaving: Record<NodeKind, Set<string>>;
};

function computePendingMaps(marks: readonly Mark[], environment: EnvironmentRef): PendingMaps {
  const renamed = {
    service: new Map<string, string>(),
    volume: new Map<string, string>(),
    config: new Map<string, string>(),
    domain: new Map<string, string>(),
  } satisfies Record<NodeKind, Map<string, string>>;
  const leaving = {
    service: new Set<string>(),
    volume: new Set<string>(),
    config: new Set<string>(),
    domain: new Set<string>(),
  } satisfies Record<NodeKind, Set<string>>;
  for (const mark of marks) {
    if (!("environment" in mark) || !sameEnvironmentRef(mark.environment, environment)) continue;
    if (mark.mark === "renamed" && mark.node !== "variable") {
      const map = renamed[mark.node];
      // Apply chained renames in submission order so A -> B -> C resolves A to C.
      let chained = false;
      for (const [origin, current] of map) {
        if (current === mark.from) {
          map.set(origin, mark.to);
          chained = true;
        }
      }
      if (!chained) map.set(mark.from, mark.to);
    } else if (mark.mark === "leaving" && "node" in mark.scope) {
      leaving[mark.scope.node].add(mark.scope.name);
    }
  }
  return { renamed, leaving };
}

function samePendingMaps(a: PendingMaps, b: PendingMaps): boolean {
  const kinds: readonly NodeKind[] = ["service", "volume", "config", "domain"];
  for (const kind of kinds) {
    if (a.renamed[kind].size !== b.renamed[kind].size) return false;
    for (const [k, v] of a.renamed[kind]) if (b.renamed[kind].get(k) !== v) return false;
    if (a.leaving[kind].size !== b.leaving[kind].size) return false;
    for (const k of a.leaving[kind]) if (!b.leaving[kind].has(k)) return false;
  }
  return true;
}

type NodeDataSnapshot = {
  domainsByService: Map<string, readonly DomainRow[]>;
  pending: PendingMaps;
  unreachableByService: Map<string, string>;
  troubleByService: Map<string, ContainerTrouble>;
  placesStatus: "loading" | "unread" | "read";
  placesUnreadMessage: string;
  placesByVolume: Map<string, VolumePlaces>;
};

type CanvasRouteMeta = {
  params: EnvironmentRouteParams;
  environmentId: string;
  environment: EnvironmentRef;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode: (kind: "service" | "resource", nodeId: string) => void;
};

export type CanvasNodeStore = ReturnType<typeof createCanvasNodeStore>;

function createCanvasNodeStore(initial: NodeDataSnapshot, initialRoute: CanvasRouteMeta) {
  let snapshot = initial;
  let route = initialRoute;
  let litVolumeId: string | null = null;
  let dropTargetGroupId: string | null = null;

  const domainListeners = new Set<() => void>();
  const pendingListeners = new Set<() => void>();
  const uptimeListeners = new Set<() => void>();
  const troubleListeners = new Set<() => void>();
  const placesListeners = new Set<() => void>();
  const litListeners = new Set<() => void>();
  const dropTargetListeners = new Set<() => void>();

  const sub = (set: Set<() => void>) => (listener: () => void) => {
    set.add(listener);
    return () => { set.delete(listener); };
  };
  const notify = (set: Set<() => void>) => {
    for (const listener of set) listener();
  };

  return {
    get params() { return route.params; },
    get environmentId() { return route.environmentId; },
    get environment() { return route.environment; },
    get navigate() { return route.navigate; },
    preloadNode: (kind: "service" | "resource", nodeId: string) => route.preloadNode(kind, nodeId),

    subscribeDomains: sub(domainListeners),
    subscribePending: sub(pendingListeners),
    subscribeUptime: sub(uptimeListeners),
    subscribeTrouble: sub(troubleListeners),
    subscribePlaces: sub(placesListeners),
    subscribeLit: sub(litListeners),
    subscribeDropTarget: sub(dropTargetListeners),

    getDomains: (serviceName: string): readonly DomainRow[] => snapshot.domainsByService.get(serviceName) ?? NO_DOMAINS,
    getPendingName: (kind: NodeKind, storeName: string): string => snapshot.pending.renamed[kind].get(storeName) ?? storeName,
    getLeaving: (kind: NodeKind, storeName: string): boolean => snapshot.pending.leaving[kind].has(storeName),
    getUnreachable: (serviceId: string): string | null => snapshot.unreachableByService.get(serviceId) ?? null,
    getTrouble: (serviceId: string): ContainerTrouble | null => snapshot.troubleByService.get(serviceId) ?? null,
    getVolumePlaces: (volumeId: string): VolumePlaces => {
      if (snapshot.placesStatus === "loading") return LOADING_PLACES;
      if (snapshot.placesStatus === "unread") return snapshot.placesByVolume.get("__unread__") ?? LOADING_PLACES;
      return snapshot.placesByVolume.get(volumeId) ?? EMPTY_PLACES;
    },

    isLitVolume: (volumeId: string): boolean => litVolumeId === volumeId,
    setLitVolume: (id: string | null) => {
      if (litVolumeId === id) return;
      litVolumeId = id;
      notify(litListeners);
    },

    isDropTargetGroup: (groupId: string): boolean => dropTargetGroupId === groupId,
    setDropTargetGroup: (id: string | null) => {
      if (dropTargetGroupId === id) return;
      dropTargetGroupId = id;
      notify(dropTargetListeners);
    },

    update(next: NodeDataSnapshot, nextRoute?: CanvasRouteMeta) {
      if (nextRoute !== undefined) route = nextRoute;
      if (next === snapshot) return;
      const prev = snapshot;
      // Preserve per-service domain array identity for unchanged services so cards don't re-render.
      const nextDomains = new Map<string, readonly DomainRow[]>();
      let domainsChanged = prev.domainsByService.size !== next.domainsByService.size;
      for (const [service, list] of next.domainsByService) {
        const old = prev.domainsByService.get(service);
        const shared = old === undefined ? list : replaceEqualDeep(old, list);
        nextDomains.set(service, shared);
        if (shared !== old) domainsChanged = true;
      }

      const pendingChanged = !samePendingMaps(prev.pending, next.pending);

      let uptimeChanged = prev.unreachableByService.size !== next.unreachableByService.size;
      if (!uptimeChanged) {
        for (const [id, host] of next.unreachableByService) {
          if (prev.unreachableByService.get(id) !== host) { uptimeChanged = true; break; }
        }
      }

      let troubleChanged = prev.troubleByService.size !== next.troubleByService.size;
      if (!troubleChanged) {
        for (const [id, t] of next.troubleByService) {
          if (prev.troubleByService.get(id) !== t) { troubleChanged = true; break; }
        }
      }

      const nextPlaces = new Map<string, VolumePlaces>();
      let placesChanged = prev.placesStatus !== next.placesStatus || prev.placesUnreadMessage !== next.placesUnreadMessage
        || prev.placesByVolume.size !== next.placesByVolume.size;
      for (const [id, entry] of next.placesByVolume) {
        const old = prev.placesByVolume.get(id);
        const shared = old === undefined ? entry : replaceEqualDeep(old, entry);
        nextPlaces.set(id, shared);
        if (shared !== old) placesChanged = true;
      }

      snapshot = {
        domainsByService: domainsChanged ? nextDomains : prev.domainsByService,
        pending: pendingChanged ? next.pending : prev.pending,
        unreachableByService: uptimeChanged ? next.unreachableByService : prev.unreachableByService,
        troubleByService: troubleChanged ? next.troubleByService : prev.troubleByService,
        placesStatus: next.placesStatus,
        placesUnreadMessage: next.placesUnreadMessage,
        placesByVolume: placesChanged ? nextPlaces : prev.placesByVolume,
      };

      if (domainsChanged) notify(domainListeners);
      if (pendingChanged) notify(pendingListeners);
      if (uptimeChanged) notify(uptimeListeners);
      if (troubleChanged) notify(troubleListeners);
      if (placesChanged) notify(placesListeners);
    },
  };
}

export const CanvasNodeStoreContext = createContext<CanvasNodeStore | null>(null);

/**
 * Hoists environment-wide canvas card subscriptions (domains, pending marks, uptime checks, crash markers,
 * volume places, hovered volume tray, and dragged group drop target) into one subscription store per canvas
 * so 100+ cards read O(1) slices via `useSyncExternalStore` instead of mounting 900+ per-card hooks.
 */
export function CanvasNodeStoreProvider({
  params,
  environmentId,
  environment,
  children,
}: {
  params: EnvironmentRouteParams;
  environmentId: string;
  environment: EnvironmentRef;
  children: ReactNode;
}) {
  const { organizationSlug } = params;
  const navigate = useNavigate();
  const router = useRouter();
  const hydrated = useHydrated();
  const scope = { organizationSlug, environmentId };
  const domainsView = useCachedStoreView(organizationSlug, domainsQuery(environment));
  const marks = usePendingMarks(organizationSlug);
  const uptimeEnabled = useUptimeEnabled(organizationSlug);
  const { data: uptimeChecks } = useQuery({ ...environmentUptimeQueryOptions(scope), enabled: uptimeEnabled });
  const { data: crashes, dataUpdatedAt: crashesUpdatedAt } = useQuery(environmentCrashesQueryOptions(scope));
  const { data: placesData } = useQuery(placesQuery(organizationSlug, environment));

  const [tick, setTick] = useState(Date.now);
  const now = Math.max(tick, crashesUpdatedAt);

  // Single shared expiry timer for all crash markers in the environment.
  useEffect(() => {
    if (crashes?.type !== "history") return;
    let soonest = Infinity;
    for (const markers of Object.values(crashes.history)) {
      for (const marker of markers) {
        const a = marker.at + LOOP_QUIET_MS;
        const b = marker.at + TROUBLE_WINDOW_MS;
        if (a > now && a < soonest) soonest = a;
        if (b > now && b < soonest) soonest = b;
      }
    }
    if (!Number.isFinite(soonest)) return;
    const timer = setTimeout(() => setTick(Date.now()), soonest - now);
    return () => clearTimeout(timer);
  }, [crashes, now]);

  const computeSnapshot = (): NodeDataSnapshot => {
    const domainsByService = new Map<string, DomainRow[]>();
    if (hydrated && domainsView?.ok) {
      for (const domain of domainsView.value.domains) {
        const list = domainsByService.get(domain.service);
        if (list) list.push(domain);
        else domainsByService.set(domain.service, [domain]);
      }
    }

    const pending = computePendingMaps(marks, environment);

    const unreachableByService = new Map<string, string>();
    if (hydrated && uptimeEnabled && uptimeChecks && !isNeedsProduction(uptimeChecks)) {
      for (const check of uptimeChecks) {
        if (check.openIncidentAt !== null) {
          unreachableByService.set(check.serviceId, new URL(check.url).hostname);
        }
      }
    }

    const troubleByService = new Map<string, ContainerTrouble>();
    if (crashes?.type === "history") {
      for (const [serviceId, markers] of Object.entries(crashes.history)) {
        const t = containerTrouble(markers, now);
        if (t !== null) troubleByService.set(serviceId, t);
      }
    }

    const placesByVolume = new Map<string, VolumePlaces>();
    let placesStatus: "loading" | "unread" | "read" = "loading";
    let placesUnreadMessage = "";
    if (placesData !== undefined) {
      if (placesData.kind === "unread") {
        placesStatus = "unread";
        placesUnreadMessage = placesData.message;
        placesByVolume.set("__unread__", { status: "unread", message: placesData.message });
      } else {
        placesStatus = "read";
        for (const [volumeId, entry] of Object.entries(placesData.places)) {
          placesByVolume.set(volumeId, { status: "read", places: entry });
        }
      }
    }

    return {
      domainsByService,
      pending,
      unreachableByService,
      troubleByService,
      placesStatus,
      placesUnreadMessage,
      placesByVolume,
    };
  };

  const nextSnapshot = computeSnapshot();
  const routeMeta: CanvasRouteMeta = {
    params,
    environmentId,
    environment,
    navigate,
    preloadNode: (kind, nodeId) => {
      if (kind === "service") {
        void router.preloadRoute({
          to: ENVIRONMENT_SERVICE_ROUTE_TO,
          params: { ...params, serviceId: nodeId },
        }).catch(() => {});
      } else {
        void router.preloadRoute({
          to: ENVIRONMENT_RESOURCE_ROUTE_TO,
          params: { ...params, resourceId: nodeId },
        }).catch(() => {});
      }
    },
  };
  const [store] = useState(() => createCanvasNodeStore(nextSnapshot, routeMeta));
  useLayoutEffect(() => {
    store.update(nextSnapshot, routeMeta);
  });

  return <CanvasNodeStoreContext value={store}>{children}</CanvasNodeStoreContext>;
}

/**
 * Lightweight canvas card/tray anchor that avoids mounting 100+ TanStack `<Link>` store subscriptions
 * (each of which runs `router.buildLocation` on mount and on every navigation) while keeping native
 * `<a href>` semantics, modifier clicks, hover preload, and `resetScroll: false` SPA navigation.
 */
export function CanvasNodeLink({
  kind,
  nodeId,
  selected,
  params,
  navigate,
  preloadNode,
  className,
  onMouseEnter,
  onMouseLeave,
  onFocus,
  children,
  ...rest
}: Omit<ComponentPropsWithoutRef<"a">, "href" | "onClick"> & {
  kind: "service" | "resource";
  nodeId: string;
  selected: boolean;
  params: EnvironmentRouteParams;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode?: (kind: "service" | "resource", nodeId: string) => void;
}) {
  const org = encodeURIComponent(params.organizationSlug);
  const project = encodeURIComponent(params.projectSlug);
  const env = encodeURIComponent(params.environmentSlug);
  const id = encodeURIComponent(nodeId);
  const href = kind === "service"
    ? `/cloud/${org}/${project}/${env}/services/${id}`
    : `/cloud/${org}/${project}/${env}/resources/${id}`;

  return (
    <a
      {...rest}
      href={href}
      data-canvas-node={nodeId}
      aria-current={selected ? "page" : undefined}
      draggable={false}
      className={className}
      onMouseEnter={(event) => {
        onMouseEnter?.(event);
        preloadNode?.(kind, nodeId);
      }}
      onMouseLeave={onMouseLeave}
      onFocus={(event) => {
        onFocus?.(event);
        preloadNode?.(kind, nodeId);
      }}
      onClick={(event) => {
        if (
          event.defaultPrevented ||
          event.button !== 0 ||
          event.metaKey ||
          event.altKey ||
          event.ctrlKey ||
          event.shiftKey
        ) {
          return;
        }
        event.preventDefault();
        if (kind === "service") {
          void navigate({
            to: ENVIRONMENT_SERVICE_ROUTE_TO,
            params: { ...params, serviceId: nodeId },
            search: (prev) => ({ ...prev, tab: selected ? prev.tab : undefined }),
            resetScroll: false,
          });
        } else {
          void navigate({
            to: ENVIRONMENT_RESOURCE_ROUTE_TO,
            params: { ...params, resourceId: nodeId },
            search: (prev) => ({ ...prev, tab: selected ? prev.tab : undefined }),
            resetScroll: false,
          });
        }
      }}
    >
      {children}
    </a>
  );
}

export function useCanvasNodeDomains(store: CanvasNodeStore, serviceName: string): readonly DomainRow[] {
  return useSyncExternalStore(store.subscribeDomains, () => store.getDomains(serviceName), () => NO_DOMAINS);
}

export function useCanvasNodePending(store: CanvasNodeStore, kind: NodeKind, storeName: string) {
  const name = useSyncExternalStore(store.subscribePending, () => store.getPendingName(kind, storeName), () => storeName);
  const leaving = useSyncExternalStore(store.subscribePending, () => store.getLeaving(kind, storeName), () => false);
  return { name, leaving };
}

export function useCanvasNodeUnreachable(store: CanvasNodeStore, serviceId: string): string | null {
  return useSyncExternalStore(store.subscribeUptime, () => store.getUnreachable(serviceId), () => null);
}

export function useCanvasNodeTrouble(store: CanvasNodeStore, serviceId: string): ContainerTrouble | null {
  return useSyncExternalStore(store.subscribeTrouble, () => store.getTrouble(serviceId), () => null);
}

export function useCanvasNodeVolumePlaces(store: CanvasNodeStore, volumeId: string): VolumePlaces {
  return useSyncExternalStore(store.subscribePlaces, () => store.getVolumePlaces(volumeId), () => LOADING_PLACES);
}

export function useIsLitVolume(volumeId: string): boolean {
  const store = use(CanvasNodeStoreContext);
  return useSyncExternalStore(
    store ? store.subscribeLit : NOOP_SUBSCRIBE,
    () => store ? store.isLitVolume(volumeId) : false,
    () => false,
  );
}

export function useIsDropTargetGroup(groupId: string): boolean {
  const store = use(CanvasNodeStoreContext);
  return useSyncExternalStore(
    store ? store.subscribeDropTarget : NOOP_SUBSCRIBE,
    () => store ? store.isDropTargetGroup(groupId) : false,
    () => false,
  );
}

const NOOP_SUBSCRIBE = () => () => {};
