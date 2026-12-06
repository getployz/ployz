import { Schema } from "effect";
import type { OrganizationClusterDomain } from "#/modules/cluster-domain/tables";

/** The Org Store's view of the Cluster Domain row, keyed by Organization id. Tokens and keys never leave the server. */
export type ClusterDomainRow = { id: string } & Pick<
  OrganizationClusterDomain,
  "name" | "recordsSyncedAt" | "traffic" | "certificateNotAfter" | "checkedAt"
>;

export const CheckClusterDomainInput = Schema.Struct({
  organizationSlug: Schema.String.check(Schema.isTrimmed(), Schema.isNonEmpty()),
});

/**
 * Whether the Cluster Domain serves traffic. Only problems the user can fix, or that break their
 * traffic, surface; the rest are Ployz's to fix and read as ready or setting up.
 */
export type ClusterDomainState =
  | { readonly kind: "setting_up" }
  | { readonly kind: "ready" }
  | { readonly kind: "attention"; readonly reason: "no_servers" | "no_public_ip" | "https_down" }
  | { readonly kind: "attention"; readonly reason: "port_80" | "port_80_taken"; readonly addresses: readonly string[] }
  | { readonly kind: "attention"; readonly reason: "ingress_down"; readonly servers: readonly string[] };

/** An ingress Server left out of the Cluster Domain's records while other Servers carry its traffic. */
export type ExcludedServer =
  | { readonly address: string; readonly reason: "port_80" | "port_80_taken" | "unchecked" }
  | { readonly server: string; readonly reason: "ingress_down" };

/**
 * What the user sees of the Cluster Domain: its state, the Servers it does without, and the IPv6 addresses Cloud
 * couldn't reach to check port 80 but still names because no other Server answered.
 */
export type ClusterDomainStatus = {
  readonly state: ClusterDomainState;
  readonly excluded: readonly ExcludedServer[];
  readonly unchecked: readonly string[];
};

export function clusterDomainStatus(
  domain: Pick<ClusterDomainRow, "recordsSyncedAt" | "traffic" | "certificateNotAfter">,
  now: Date,
): ClusterDomainStatus {
  const { traffic } = domain;
  const probed = traffic?.kind === "probed" ? traffic : null;
  const closed = (probed?.unreachable ?? []).map((server) => server.address);
  const taken = (probed?.taken ?? []).map((server) => server.address);
  const down = (probed?.down ?? []).map((server) => server.name);
  const unchecked = (probed?.unchecked ?? []).map((server) => server.address);
  // A row checked before `reachable` was stored can't say whether any Server answered, so it reads as none did.
  if (probed?.reachable?.length) {
    return {
      state: clusterDomainState(domain, now),
      excluded: [
        ...closed.map((address) => ({ address, reason: "port_80" as const })),
        ...taken.map((address) => ({ address, reason: "port_80_taken" as const })),
        ...down.map((server) => ({ server, reason: "ingress_down" as const })),
        ...unchecked.map((address) => ({ address, reason: "unchecked" as const })),
      ],
      unchecked: [],
    };
  }
  const state: ClusterDomainState = traffic?.kind === "no_servers" || traffic?.kind === "no_public_ip"
    ? { kind: "attention", reason: traffic.kind }
    : taken.length > 0
    ? { kind: "attention", reason: "port_80_taken", addresses: taken }
    : down.length > 0
    ? { kind: "attention", reason: "ingress_down", servers: down }
    : closed.length > 0
    ? { kind: "attention", reason: "port_80", addresses: closed }
    : clusterDomainState(domain, now);
  return { state, excluded: [], unchecked };
}

/** The state once some Server carries traffic: what Ployz is still setting up or fixing. */
function clusterDomainState(
  domain: Pick<ClusterDomainRow, "recordsSyncedAt" | "certificateNotAfter">,
  now: Date,
): ClusterDomainState {
  if (domain.certificateNotAfter !== null && domain.certificateNotAfter <= now) return { kind: "attention", reason: "https_down" };
  if (domain.recordsSyncedAt === null || domain.certificateNotAfter === null) return { kind: "setting_up" };
  return { kind: "ready" };
}

function statusCopy(status: ClusterDomainState) {
  if (status.kind === "ready") return { message: null, action: null } as const;
  if (status.kind === "setting_up") return { message: "This usually takes a few minutes.", action: null } as const;
  switch (status.reason) {
    case "no_servers":
      return { message: "No server takes web traffic.", action: "servers" } as const;
    case "no_public_ip":
      return { message: "None of your servers has a public IP address.", action: "servers" } as const;
    case "port_80":
      return { message: `Traffic can’t reach ${status.addresses.join(", ")}. Open port 80 in the Server’s firewall (for example ufw allow 80/tcp).`, action: "check" } as const;
    case "port_80_taken":
      return { message: `Something else answers on port 80 of ${status.addresses.join(", ")}. Free the port for Ployz.`, action: "check" } as const;
    case "ingress_down":
      return { message: `Ingress isn’t running on ${status.servers.join(", ")}. Deploy to bring it back.`, action: "check" } as const;
    case "https_down":
      return { message: "HTTPS isn’t working right now. We’re fixing it.", action: null } as const;
  }
}

function excludedCopy(excluded: readonly ExcludedServer[]) {
  const on = (reason: ExcludedServer["reason"]) =>
    excluded.flatMap((server) => server.reason !== reason ? [] : "address" in server ? [server.address] : [server.server]).join(", ");
  const closed = on("port_80");
  const taken = on("port_80_taken");
  const down = on("ingress_down");
  const unchecked = on("unchecked");
  return [
    closed && `Port 80 closed on ${closed}.`,
    taken && `Port 80 taken on ${taken}.`,
    down && `Ingress isn’t running on ${down}.`,
    unchecked && `Ployz Cloud can’t reach ${unchecked} over IPv6 to check port 80, so traffic skips it.`,
  ]
    .filter(Boolean).join(" ");
}

export function clusterDomainCopy(status: ClusterDomainStatus | null) {
  const copy = status === null ? { message: "You’ll get one when you generate your first domain.", action: null } as const : statusCopy(status.state);
  const unchecked = status === null || status.unchecked.length === 0
    ? ""
    : `Ployz Cloud can’t reach ${status.unchecked.join(", ")} over IPv6, so it didn’t check port 80 there.`;
  const excluded = status === null ? "" : [excludedCopy(status.excluded), unchecked].filter(Boolean).join(" ");
  return { ...copy, excluded };
}
