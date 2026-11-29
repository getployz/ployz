import { DEFAULT_REGION } from "./server-regions";

export type Placed = {
  readonly key: string;
  readonly name: string;
  readonly environment: string;
  /**
   * The region keys its Service runs in, in any case: the regions it sets its replicas by, else the one its Environment
   * names. Empty where no Environment owns it or its Environment went unread.
   */
  readonly regions: readonly string[];
  /** `regions` are the ones it counts its replicas in, so a Server in one of them holds that region's replica. */
  readonly perRegion: boolean;
  /** Its Environment's Working State couldn't be read, so where its Services run next is unknown, not any region. */
  readonly unread: boolean;
};

/**
 * A Placed a region change takes off the Server, and what the next Deploy does with it. It `moves` when every region it
 * runs in still has a Server that can run it: `to` names the ones in `searched`, the regions it must keep running in,
 * which is the one the Server leaves when it counts replicas by region, else all its `regions`. It `waits`, and keeps
 * running where it is, when the regions in `empty` have none.
 */
export type Leaving = Placed & (
  | { readonly next: "moves"; readonly to: readonly string[]; readonly searched: readonly string[] }
  | { readonly next: "waits"; readonly empty: readonly string[] }
);

/** An Environment's Namespace as the Store names it, with where its Services run. */
type OwnedNamespace = {
  readonly namespace: string;
  readonly project: string;
  readonly environment: string;
  readonly region?: string;
  readonly unread?: boolean;
  /** The regions each Service that sets its replicas by region runs in, whatever the Environment names. */
  readonly replica_regions?: Readonly<Record<string, readonly string[]>>;
};

/**
 * Each Service on a Server with its Environment (`project/environment`) and the regions it runs in. A Service no
 * Environment owns names neither, so it never leaves.
 */
export function placedServices(
  services: readonly { readonly identity: string; readonly name: string; readonly namespace: string | null }[],
  owned: readonly OwnedNamespace[],
): Placed[] {
  return services.map(({ identity, name, namespace }) => {
    const owner = owned.find((each) => each.namespace === namespace);
    const own = owner?.replica_regions?.[name];
    return {
      key: identity,
      name,
      environment: owner === undefined ? namespace ?? "" : `${owner.project}/${owner.environment}`,
      regions: own ?? (owner === undefined || owner.unread === true ? [] : [owner.region ?? DEFAULT_REGION]),
      perRegion: own !== undefined,
      unread: owner?.unread === true,
    };
  });
}

/** The Services whose Environment couldn't be read, by Environment: what a region change can't say it moves. */
export function unreadEnvironments(placed: readonly Placed[]): string[] {
  return [...new Set(placed.filter(({ unread }) => unread).map(({ environment }) => environment))].sort();
}

/**
 * What a Deploy takes off the Server `serverId` once it is in region `to`. A Server with no region is in default. A Service that runs in one
 * region leaves when `to` isn't it. A Service that counts replicas by region leaves too when the Server holds the
 * replica of the region it is in now, which it stops doing once `to` is another, though `to` is counted as well. Region
 * keys compare without case. A Deploy places a Service only when each of its regions has a Server that takes Services
 * and is `reachable`, this Server counting in `to`: then it moves to the other such Servers, else it waits.
 */
export function leavingServer(
  serverId: string,
  to: string,
  placed: readonly Placed[],
  servers: readonly {
    readonly id: string;
    readonly name: string;
    readonly region: string | null;
    readonly acceptsServices: boolean;
    /** A Deploy asks it: it reads up or suspect and its daemon answers. The planner places nothing on the rest. */
    readonly reachable: boolean;
  }[],
): Leaving[] {
  const here = to.toLowerCase();
  const regionOf = (region: string | null) => (region ?? DEFAULT_REGION).toLowerCase();
  const server = servers.find(({ id }) => id === serverId);
  const from = server === undefined ? undefined : regionOf(server.region);
  const after = servers
    .filter((each) => each.acceptsServices && each.reachable)
    .map(({ id, name, region }) => ({ id, name, region: id === serverId ? here : regionOf(region) }));
  return placed.flatMap((item): Leaving[] => {
    const regions = item.regions.map((region) => region.toLowerCase());
    if (regions.length === 0) return [];
    const heldRegion = item.perRegion && from !== undefined && regions.includes(from) && from !== here ? from : null;
    if (heldRegion === null && regions.includes(here)) return [];
    const empty = item.regions.filter((region) => !after.some((server) => server.region === region.toLowerCase()));
    if (empty.length > 0) return [{ ...item, next: "waits", empty }];
    const searched = heldRegion === null ? item.regions : item.regions.filter((region) => region.toLowerCase() === heldRegion);
    const wanted = searched.map((region) => region.toLowerCase());
    const there = after.filter((other) => other.id !== serverId && wanted.includes(other.region));
    return [{ ...item, next: "moves", to: there.map(({ name }) => name).sort(), searched }];
  });
}
