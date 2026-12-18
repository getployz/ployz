import type { JsonValue } from "@ployz/sdk";
import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { parseDockerVolumeName } from "#/modules/runtime/naming";
import { admits, replicaRows, whereText } from "./replica-rows";

/** A Service the next Deploy leaves waiting, or refuses, and why, in the reason `ployz deploy` then gives. */
export type DeployWait = { readonly service: string; readonly why: string; readonly refused: boolean };

const listOf = (word: string) => (names: readonly string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} ${word} ${names.at(-1)}`);
const anyOf = listOf("or");
const allOf = listOf("and");

type Lens = {
  /** Each Service with its `replicas` as the next Deploy has it. */
  services: readonly { readonly name: string; readonly replicas: JsonValue }[];
  /** The Environment's region as the next Deploy has it. */
  home: string;
  volumes: readonly SharedVolume[];
  /** The copies of Volumes the Servers hold, by Docker volume name. */
  copies: readonly { readonly machineId: string; readonly name: string; readonly role: string }[];
  servers: readonly { readonly id: string; readonly name: string; readonly region: string | null; readonly labels?: Readonly<Record<string, string>> }[];
};

type SharedVolume = { readonly id: string; readonly name: string; readonly mounts: readonly { readonly service: string }[] };

const EMPTY_WRITERS: readonly Lens["copies"][number][] = [];

function read({ services, home, copies, servers }: Lens) {
  const regionOf = new Map(servers.map(({ id, region }) => [id, region?.toLowerCase() ?? DEFAULT_REGION]));
  const keptIn = new Map(services.map(({ name, replicas }) =>
    [name, [...new Set(replicaRows(replicas, home).flatMap(({ region, count }) => (count > 0 ? [region] : [])))]]));
  const writersByVolume = new Map<string, Lens["copies"][number][]>();
  for (const copy of copies) {
    if (copy.role !== "writer" || !regionOf.has(copy.machineId)) continue;
    const volumeId = parseDockerVolumeName(copy.name)?.volumeId;
    if (volumeId === undefined) continue;
    let list = writersByVolume.get(volumeId);
    if (!list) {
      list = [];
      writersByVolume.set(volumeId, list);
    }
    list.push(copy);
  }
  for (const list of writersByVolume.values()) {
    if (list.length > 1) list.sort((a, b) => a.machineId.localeCompare(b.machineId));
  }
  const writersOf = (volume: string) => writersByVolume.get(volume) ?? EMPTY_WRITERS;
  /** Where Services that share a Volume have to run: the region of the Server that writes it. Null before it is made. */
  const homeOf = (volume: string): string | null => regionOf.get(writersOf(volume)[0]?.machineId ?? "") ?? null;
  return { regionOf, keptIn, writersOf, homeOf };
}

/**
 * Why the Deploy refuses `name`, kept in `region`, when `volume` is not written there and another Service sharing it is
 * kept away from that region, since no one Server could ever suit both, in a few words and in full. Null when it
 * doesn't. `why` says so as the Engine's planner does (`shared_elsewhere` in core/crates/ployz/src/deploy/planning/volumes.rs),
 * and `mount` as the way to a mount of `volume` on `name` not saved yet. A mount on a made Volume outside its region is
 * refused whatever the other sharers are set to, since the mounting Service could never start.
 */
function splitRefusal(name: string, region: string, volume: SharedVolume, lens: ReturnType<typeof read>, mounting = false) {
  const { regionOf, keptIn, writersOf, homeOf } = lens;
  const sharers = [...new Set(volume.mounts.map(({ service }) => service))].sort();
  const home = homeOf(volume.id);
  const located = home !== null;
  if (!(mounting && located) && !sharers.some((sharer) => keptIn.get(sharer)?.includes(region) === false)) return null;
  if (writersOf(volume.id).some(({ machineId }) => regionOf.get(machineId) === region)) return null;
  const kept = sharers.flatMap((sharer) => {
    const regions = keptIn.get(sharer);
    return sharer !== name && regions?.length ? [{ sharer, regions }] : [];
  });
  const each = [{ sharer: name, regions: [region] }, ...kept];
  if (home === null) each.sort((a, b) => a.sharer.localeCompare(b.sharer));
  const short = home === null ? `Must run with ${allOf(kept.map(({ sharer }) => sharer))}` : `Must run in ${home}`;
  const why = home === null
    ? `${volume.name} isn't made yet. ${allOf(each.map(({ sharer, regions }) => `${sharer} is set to ${allOf(regions)}`))}. Set them all to one region`
    : `${volume.name} is in ${home} and ${name} is set to ${region}. Set ${name} to ${home}`;
  const together = allOf(each.map(({ sharer }) => sharer));
  const [agreed, ...apart] = new Set(kept.flatMap(({ regions }) => regions));
  const mount = home === null
    ? `To mount ${volume.name}, ${agreed !== undefined && apart.length === 0 ? `set ${name} to ${agreed}` : `set ${together} to one region`}`
    : `To mount ${volume.name}, set ${name} to ${home}`;
  return { short, why: `${together} share the Volume ${volume.name}, so they have to run in the same region. ${why}`, mount };
}

/**
 * The Services the next Deploy leaves waiting for where they are kept, as far as the Servers seen say. A Service kept
 * in a region no Server is in waits for one. A Service kept in one region waits when a Volume it mounts is written on
 * a Server outside it, since the Deploy runs it where its Volume is written and moves no Volume. A mirror is no copy it
 * can run on. Nothing waits before the Servers are known.
 *
 * The Deploy refuses, before any of that, a Service that would run apart from a Service it shares a Volume with.
 */
export function deployWaits(lens: Lens): DeployWait[] {
  const { services, volumes, servers, home } = lens;
  if (servers.length === 0) return [];
  const seen = read(lens);
  const { regionOf, keptIn, writersOf } = seen;
  const placed = servers.map(({ id, name, region, labels }) => ({ id, name, region: region?.toLowerCase() ?? DEFAULT_REGION, labels: labels ?? {} }));
  const placedById = new Map(placed.map((server) => [server.id, server]));
  const mountedByService = new Map<string, SharedVolume[]>();
  for (const volume of volumes) {
    const seenServices = new Set<string>();
    for (const { service } of volume.mounts) {
      if (seenServices.has(service)) continue;
      seenServices.add(service);
      let list = mountedByService.get(service);
      if (!list) {
        list = [];
        mountedByService.set(service, list);
      }
      list.push(volume);
    }
  }
  return services.flatMap(({ name, replicas }): DeployWait[] => {
    const regions = keptIn.get(name) ?? [];
    const [region, ...others] = regions;
    const mounted = mountedByService.get(name) ?? [];
    const rows = Array.isArray(replicas) ? replicaRows(replicas, home) : null;
    if (rows !== null) {
      for (const volume of mounted) {
        const holders = writersOf(volume.id).flatMap(({ machineId }) => {
          const server = placedById.get(machineId);
          return server ? [server] : [];
        });
        const [holder] = holders;
        if (holder === undefined || holders.some((server) => rows.every((row) => admits(row, server)))) continue;
        return [{ service: name, why: `its Volume ${volume.name} is on ${holder.name}, which its row of replicas doesn't match. Move it with ployz volume mirror ${volume.name} --to <a server the row matches> --wait, then ployz service move ${name} --to that server, or set the row to match ${holder.name}`, refused: false }];
      }
    }
    if (region !== undefined && others.length === 0) {
      for (const volume of mounted) {
        const refusal = splitRefusal(name, region, volume, seen);
        if (refusal !== null) return [{ service: name, why: refusal.why, refused: true }];
      }
    }
    const unmatched = replicaRows(replicas, home).filter((row) => row.count > 0 && !placed.some((server) => admits(row, server)));
    if (unmatched.some((row) => whereText(row) !== row.region)) {
      return [{ service: name, why: `no Server matches ${anyOf(unmatched.map(whereText))}`, refused: false }];
    }
    if (unmatched.length > 0) return [{ service: name, why: `no Server in ${anyOf(unmatched.map(({ region }) => region))}`, refused: false }];
    if (rows !== null || region === undefined || others.length > 0) return [];
    for (const volume of mounted) {
      const writers = writersOf(volume.id);
      if (writers.length === 0 || writers.some(({ machineId }) => regionOf.get(machineId) === region)) continue;
      const server = placedById.get(writers[0]?.machineId ?? "");
      if (server === undefined) continue;
      const at = regionOf.get(server.id);
      return [{ service: name, why: `its Volume ${volume.name} is in ${at}. Move it with ployz volume mirror ${volume.name} --to <a server in ${region}> --wait, then ployz service move ${name} --to that server, or run it in ${at}`, refused: false }];
    }
    return [];
  });
}

/** Pre-indexes `lens` once to check why the Deploy would refuse any Service mounting `volume`. */
export function mountSplitter(volume: SharedVolume, lens: Omit<Lens, "volumes">): (service: string) => { short: string; why: string } | null {
  if (lens.servers.length === 0) return () => null;
  const seen = read({ ...lens, volumes: [] });
  return (service: string) => {
    const [region, ...others] = seen.keptIn.get(service) ?? [];
    if (region === undefined || others.length > 0) return null;
    const refusal = splitRefusal(service, region, { ...volume, mounts: [...volume.mounts, { service }] }, seen, true);
    return refusal && { short: refusal.short, why: refusal.mount };
  };
}

/** Why the Deploy would refuse `service` once it mounts `volume`, in a few words and as the way to the mount. Null when it wouldn't. */
export function mountSplit(service: string, volume: SharedVolume, lens: Omit<Lens, "volumes">) {
  return mountSplitter(volume, lens)(service);
}

/** The region a Service has to run in because it shares a Volume, which Volume, who with, and whether the Volume is in it. */
export type SharedRegion = { readonly region: string; readonly volume: string; readonly sharers: readonly string[]; readonly located: boolean };

/**
 * Where `service` has to run because it shares a Volume: the region of the Server that writes the Volume. A Volume not
 * made yet holds its Services to the region they are all set to, when they agree. Null when nothing decides.
 */
export function sharedRegion(service: string, lens: Lens): SharedRegion | null {
  let seen: ReturnType<typeof read> | null = null;
  for (const volume of lens.volumes) {
    const all = [...new Set(volume.mounts.map((mount) => mount.service))].sort();
    const sharers = all.filter((other) => other !== service);
    if (sharers.length === all.length || sharers.length === 0) continue;
    const resolved = (seen ??= read(lens));
    const home = resolved.homeOf(volume.id);
    if (home !== null) return { region: home, volume: volume.name, sharers, located: true };
    const regions = new Set(all.flatMap((sharer) => resolved.keptIn.get(sharer) ?? []));
    const [only] = regions;
    if (only !== undefined && regions.size === 1) return { region: only, volume: volume.name, sharers, located: false };
  }
  return null;
}
