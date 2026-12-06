import type { DnsRecord, DomainRow } from "@ployz/sdk";
import { type CloudflareSetup, type ClusterIngressObservation, type MovedHostname, unservedMoves } from "#/modules/ingress/doors";
import { tunnelTarget } from "#/modules/ingress/cloudflare.zone";
import type { DoorsWant } from "#/modules/ingress/doors.states";

/** Where a Service lives, by the names the Store gives its Project and Environment. */
export type ServicePlace = { readonly project: string; readonly environment: string; readonly service: string };

/** One public address a Service has in Working State, with the Store's status for it. */
export type PublicAddress = ServicePlace & {
  readonly kind: "generated" | "custom";
  /** Null for a generated address before the Cluster has a domain to put it under. */
  readonly hostname: string | null;
  /** A generated address's own label. */
  readonly prefix: string | null;
  readonly status: DomainRow["status"];
  readonly reason: string | null;
  /** Live after the next Deploy, not before. */
  readonly undeployed: boolean;
  /** The records that point a custom domain at the way in used now. */
  readonly records: readonly DnsRecord[];
};

/** Every public address in the Cluster's Environments. `partial` when an Environment couldn't be read. */
export type PublicAddresses = { readonly addresses: readonly PublicAddress[]; readonly partial: boolean };

export function publicAddressOf(place: Omit<ServicePlace, "service">, domain: DomainRow): PublicAddress {
  return {
    ...place,
    service: domain.service,
    kind: domain.kind,
    hostname: domain.hostname,
    prefix: domain.kind === "generated" ? domain.prefix : null,
    status: domain.status,
    reason: domain.reason,
    undeployed: domain.status === "setting_up" && domain.action?.type === "deploy",
    records: domain.records ?? [],
  };
}

/** A generated address and the name the switch gives it. An undeployed one takes the new name at its first Deploy. */
export type PlannedMove = ServicePlace & { readonly from: string; readonly to: string; readonly undeployed: boolean };

/**
 * A custom domain after the switch: the record that points it at the new way in, `covered` when the zone's wildcard
 * record already does, or `tooDeep` when it sits two labels under the zone, where Cloudflare's free certificate can't reach.
 */
export type PlannedRecord = ServicePlace & {
  readonly hostname: string;
  readonly now: readonly DnsRecord[];
  readonly next: DnsRecord | null;
  readonly covered: boolean;
  readonly tooDeep: boolean;
};

/** An Environment the switch redeploys, with the Services whose generated addresses move. */
export type PlannedRedeploy = { readonly project: string; readonly environment: string; readonly services: readonly string[] };

/** Everything a switch to `to` changes, listed for the person before it starts. */
export type SwitchPlan = {
  readonly to: DoorsWant;
  readonly zone: string | null;
  readonly hostedName: string | null;
  readonly tunnelName: string | null;
  /** The servers that take web traffic: the ports open or close on these. */
  readonly servers: readonly string[];
  readonly moves: readonly PlannedMove[];
  readonly records: readonly PlannedRecord[];
  readonly redeploys: readonly PlannedRedeploy[];
  /** Why the switch can't go ahead now, or why the lists may be short. */
  readonly gap: string | null;
  /** Some Environments couldn't be read, so an address may be missing. */
  readonly partial: boolean;
};

/** The record name relative to the registrable domain, the way the Store names it: the last two labels are the domain. */
const recordName = (hostname: string) => {
  const labels = hostname.split(".");
  return labels.length > 2 ? labels.slice(0, -2).join(".") : "@";
};

const depthUnder = (hostname: string, zone: string) => {
  if (!hostname.endsWith(`.${zone}`)) return null;
  return hostname.slice(0, -(zone.length + 1)).split(".").length;
};

/** The record that points `hostname` at the way in `to` leads to. */
function nextRecord(hostname: string, to: DoorsWant, setup: CloudflareSetup | null, hosted: string | null) {
  if (to === "tunnel") {
    const depth = setup === null ? null : depthUnder(hostname, setup.zone);
    if (depth === 1) return { next: null, covered: true, tooDeep: false };
    if (depth !== null) return { next: null, covered: false, tooDeep: true };
    const next = setup?.tunnelId ? { type: "CNAME", name: recordName(hostname), value: tunnelTarget(setup.tunnelId) } satisfies DnsRecord : null;
    return { next, covered: false, tooDeep: false };
  }
  const next = hosted === null ? null : { type: "CNAME", name: recordName(hostname), value: hosted } satisfies DnsRecord;
  return { next, covered: false, tooDeep: false };
}

/**
 * The plan for a switch to `to`, from the Store's addresses: every generated address under the base the switch leaves
 * gets its label under the other one, deployed or not, and every custom domain gets the record for the new way in.
 */
export function planSwitch(input: {
  readonly to: DoorsWant;
  readonly setup: CloudflareSetup | null;
  readonly hosted: string | null;
  readonly addresses: PublicAddresses;
  readonly servers: readonly string[];
  readonly gap: string | null;
}): SwitchPlan {
  const { to, setup, hosted, addresses } = input;
  const zone = setup?.zone ?? null;
  const from = to === "tunnel" ? hosted : zone;
  const next = to === "tunnel" ? zone : hosted;
  const moves = from === null || next === null ? [] : addresses.addresses.flatMap((address) => {
    if (address.kind !== "generated" || address.hostname === null || address.prefix === null) return [];
    if (!address.hostname.endsWith(`.${from}`)) return [];
    const { project, environment, service, undeployed } = address;
    return [{ project, environment, service, undeployed, from: address.hostname, to: `${address.prefix}.${next}` } satisfies PlannedMove];
  });
  const records = addresses.addresses.flatMap((address) => {
    if (address.kind !== "custom" || address.hostname === null) return [];
    const { project, environment, service } = address;
    return [{ project, environment, service, hostname: address.hostname, now: address.records, ...nextRecord(address.hostname, to, setup, hosted) } satisfies PlannedRecord];
  });
  const redeploys = new Map<string, { project: string; environment: string; services: Set<string> }>();
  for (const move of moves) {
    if (move.undeployed) continue;
    const key = `${move.project}/${move.environment}`;
    const entry = redeploys.get(key) ?? { project: move.project, environment: move.environment, services: new Set<string>() };
    entry.services.add(move.service);
    redeploys.set(key, entry);
  }
  const byName = (a: { project: string; environment: string }, b: { project: string; environment: string }) =>
    `${a.project}/${a.environment}`.localeCompare(`${b.project}/${b.environment}`);
  return {
    to,
    zone,
    hostedName: hosted,
    tunnelName: setup?.tunnelName ?? null,
    servers: input.servers,
    moves: [...moves].sort((a, b) => a.from.localeCompare(b.from)),
    records: [...records].sort((a, b) => a.hostname.localeCompare(b.hostname)),
    redeploys: [...redeploys.values()].map(({ services, ...place }) => ({ ...place, services: [...services].sort() })).sort(byName),
    gap: input.gap,
    partial: addresses.partial,
  };
}

/**
 * How many of the deployed moves the Servers serve under the new name, as one look at them shows. Null when the look
 * missed some Servers, since a name they serve can't be counted.
 */
export function movesServed(moves: readonly PlannedMove[], observed: ClusterIngressObservation | null) {
  if (observed === null || observed.partial) return null;
  const deployed = moves.filter((move) => !move.undeployed);
  const asMoved = deployed.map(({ from, to, service }) => ({ from, to, service, namespace: "" }) satisfies MovedHostname);
  const published = observed.hostnames.map((hostname) => ({ ...hostname, namespace: "" }));
  return { served: deployed.length - unservedMoves(published, asMoved).length, total: deployed.length };
}
