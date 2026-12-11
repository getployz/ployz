import "@tanstack/react-start/server-only";
import { X509Certificate } from "node:crypto";
import { isIPv6 } from "node:net";
import type { PublishCertificateMaterialRequest, RuntimeView } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Clock, Data, Effect } from "effect";
import { loadClusterDomain } from "#/modules/cluster-domain/cluster-domain.server";
import { type IngressAnswer, probeIngress } from "#/modules/cluster-domain/ingress-probe.server";
import { ingressAwakeOn } from "#/modules/cluster-domain/ingress-running";
import {
  HostedDnsError,
  type HostedDomainTarget,
  putHostedDomainRecords,
  renewHostedDomainLease,
  requestHostedDomainCertificate,
} from "#/modules/cluster-domain/hosted-dns.server";
import {
  type ClusterDomainTraffic,
  type IngressServerAddress,
  type IngressServerName,
  organizationClusterDomain,
} from "#/modules/cluster-domain/tables";
import { createWildcardCsr } from "#/modules/cluster-domain/wildcard-csr.server";
import { OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";
import { NotFound } from "#/server/public-error";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

/** The wildcard is replaced once it has less than this left. */
const CERTIFICATE_RENEW_BEFORE_MS = 30 * 86_400_000;
/** A failed replacement with fewer days than this left is an operator error, not a warning. */
const CERTIFICATE_ALARM_BEFORE_DAYS = 14;

/**
 * Hosted DNS rejects the stored token (401), reaped the name (404) or retired it (410).
 * The name never changes, so retrying cannot help: an operator must.
 */
export class ClusterDomainUnusable extends Data.TaggedError("ClusterDomainUnusable")<{
  readonly name: string;
  readonly message: string;
}> {
  readonly retriable = false as const;
}

/**
 * What the sync found about the ingress Servers: the stored `ClusterDomainTraffic`, plus `unknown`
 * (a paired Cluster could not be reached or its frame could not be read).
 */
export type IngressProbe =
  | { kind: "unknown" }
  | Exclude<ClusterDomainTraffic, { kind: "probed" }>
  | Required<Extract<ClusterDomainTraffic, { kind: "probed" }>>;

/** Publishes Certificate Material to the Organization's Cluster. False when no Cluster is connected. */
const publishToCluster = Effect.fn("ClusterDomain.publishToCluster")(function* (
  organizationId: string,
  request: PublishCertificateMaterialRequest,
) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status !== "connected") return false;
  yield* session.connected.publishCertificateMaterial(request);
  return true;
}, Effect.scoped);

/** Runs one bearer call against the Organization's reserved name; the sync only runs for an Organization that has one. */
export const withClusterDomain = <A, R>(
  organizationId: string,
  call: (target: HostedDomainTarget) => Effect.Effect<A, HostedDnsError, R>,
) => Effect.gen(function* () {
  const row = yield* loadClusterDomain(organizationId);
  if (!row) return yield* new NotFound({ message: "The Organization has no Cluster Domain." });
  const token = (yield* SecretEncryption).decrypt(row.encryptedToken);
  return yield* call({ endpoint: row.endpoint, name: row.name, token }).pipe(Effect.catchIf(
    (error) => error.status === 401 || error.status === 404 || error.status === 410,
    (error) => Effect.logError("Hosted DNS no longer accepts the Cluster Domain; an operator must restore it.", { name: row.name, status: error.status }).pipe(
      Effect.andThen(Effect.fail(new ClusterDomainUnusable({ name: row.name, message: `Hosted DNS answered ${error.status} for ${row.name}.` }))),
    ),
  ));
});

const PROBE_CONCURRENCY = 16;
const NOTHING_SERVED: string[] = [];

/**
 * Probes every ingress Server with a public IP in the Cluster's runtime frame, and names the certificates the frame
 * shows the Cluster serving, so the sync republishes the wildcard only when the Cluster lacks it.
 */
export const probeIngressServers = Effect.fn("ClusterDomain.probeIngressServers")(function* (organizationId: string) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status === "no_connection") return { probe: { kind: "no_servers" } satisfies IngressProbe, served: NOTHING_SERVED };
  if (session.status !== "connected") return { probe: { kind: "unknown" } satisfies IngressProbe, served: NOTHING_SERVED };
  const frame = yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS);
  const served = frame.certificates.flatMap(({ hostname, status }) => status === "available" ? [hostname] : []);
  return { probe: yield* probeFrame(frame), served };
}, Effect.scoped, Effect.catch((error) =>
  Effect.logWarning("No runtime frame for the Cluster Domain sync; records stay as published.", error)
    .pipe(Effect.as({ probe: { kind: "unknown" } satisfies IngressProbe, served: NOTHING_SERVED }))));

const probeFrame = Effect.fn("ClusterDomain.probeFrame")(function* (frame: RuntimeView) {
  if (frame.machines.length === 0) return { kind: "no_servers" } satisfies IngressProbe;
  const accepting = frame.machines.filter(({ machine }) => machine.accepts_ingress);
  // With web traffic off everywhere, no Server receives traffic whatever addresses they have.
  if (accepting.length === 0) return { kind: "no_servers" } satisfies IngressProbe;
  const ingress = accepting.filter(({ machine }) => machine.public_ip !== null);
  if (ingress.length === 0) return { kind: "no_public_ip" } satisfies IngressProbe;
  // A down Server reads Offline on the Servers page, where the user fixes it; probing it would only time out.
  const servers = ingress.flatMap(({ machine, membership }): IngressServerName[] =>
    membership !== "down" && machine.public_ip !== null
      ? [{ machineId: machine.id, address: machine.public_ip, name: machine.name }]
      : []);
  if (servers.length === 0) return { kind: "no_servers" } satisfies IngressProbe;
  const offline = ingress.flatMap(({ machine, membership }): IngressServerAddress[] =>
    membership === "down" && machine.public_ip !== null ? [{ machineId: machine.id, address: machine.public_ip }] : []);
  const awake = ingressAwakeOn(frame);
  const unobserved = new Set<string>(incompleteKeys(frame, "machine"));
  // An incomplete container row carries no Machine id, so it could be the Ingress Proxy on any Server.
  const containersUnobserved = incompleteKeys(frame, "container").length > 0;
  const probed = yield* Effect.forEach(servers, (server) =>
    probeIngress(`http://${isIPv6(server.address) ? `[${server.address}]` : server.address}`, server.machineId)
      .pipe(Effect.map((answer) => ({ server, answer }))), { concurrency: PROBE_CONCURRENCY });
  const answering = (wanted: IngressAnswer) => probed.flatMap(({ server, answer }) => answer === wanted ? [server] : []);
  const isDown = ({ machineId }: IngressServerAddress) =>
    !containersUnobserved && !awake.has(machineId) && !unobserved.has(machineId);
  const closed = answering("closed");
  const silent = closed.filter((server) => !isDown(server)).map(({ machineId, address }) => ({ machineId, address }));
  const unknown = new Set(ingress.filter(({ membership }) => !["up", "suspect", "down"].includes(membership)).map(({ machine }) => machine.id));
  const uncheckable = silent.filter(({ address }) => isIPv6(address));
  return {
    kind: "probed",
    reachable: answering("ployz").map(({ machineId, address }) => ({ machineId, address })),
    unreachable: silent.filter(({ address }) => !isIPv6(address)),
    taken: answering("taken").map(({ machineId, address }) => ({ machineId, address })),
    down: closed.filter(isDown),
    unchecked: uncheckable.filter(({ machineId }) => !unknown.has(machineId)),
    offline: [...offline, ...uncheckable.filter(({ machineId }) => unknown.has(machineId))],
  } satisfies IngressProbe;
});

/** Records what the probe found and when. An unknown probe clears the finding: an offline Cluster reads as ready. */
export const recordClusterDomainCheck = Effect.fn("ClusterDomain.recordCheck")(function* (
  organizationId: string,
  probe: IngressProbe,
) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(organizationClusterDomain).set({
    traffic: probe.kind === "unknown" ? null : probe,
    checkedAt: sql`now()`,
    updatedAt: sql`now()`,
  }).where(eq(organizationClusterDomain.organizationId, organizationId));
});

/** Points the apex at the reachable ingress Servers: a full-set PUT, which also renews the lease. */
export const publishClusterDomainRecords = Effect.fn("ClusterDomain.publishRecords")(function* (
  organizationId: string,
  reachable: IngressServerAddress[],
) {
  const addresses = reachable.map((server) => server.address);
  yield* withClusterDomain(organizationId, (target) => putHostedDomainRecords({
    ...target,
    a: addresses.filter((address) => !isIPv6(address)),
    aaaa: addresses.filter((address) => isIPv6(address)),
  }));
  const { drizzle } = yield* Database;
  yield* drizzle.update(organizationClusterDomain).set({
    recordsSyncedAt: sql`now()`,
    leaseRenewedAt: sql`now()`,
    updatedAt: sql`now()`,
  }).where(eq(organizationClusterDomain.organizationId, organizationId));
});

/** Renews the lease when no records were PUT, so an Organization with no reachable Cluster keeps its name. */
export const renewClusterDomainLease = Effect.fn("ClusterDomain.renewLease")(function* (organizationId: string) {
  yield* withClusterDomain(organizationId, renewHostedDomainLease);
  const { drizzle } = yield* Database;
  yield* drizzle.update(organizationClusterDomain).set({ leaseRenewedAt: sql`now()`, updatedAt: sql`now()` })
    .where(eq(organizationClusterDomain.organizationId, organizationId));
});

/**
 * Replaces the wildcard for `name` and `*.name` when there is none or it has under 30 days left:
 * a fresh key and CSR, the chain from Hosted DNS, the key stored encrypted. A Hosted DNS failure
 * (a 429 included) keeps the current certificate; the next sync tries again. Under 14 days left
 * the failure is logged as an operator error.
 */
export const ensureClusterDomainCertificate = Effect.fn("ClusterDomain.ensureCertificate")(function* (organizationId: string) {
  const notAfter = (yield* loadClusterDomain(organizationId))?.certificateNotAfter ?? null;
  const msLeft = notAfter === null ? null : notAfter.getTime() - new Date().getTime();
  if (msLeft !== null && msLeft > CERTIFICATE_RENEW_BEFORE_MS) return false;
  const issued = yield* withClusterDomain(organizationId, ({ endpoint, name, token }) => {
    const { privateKeyPem, csrPem } = createWildcardCsr(name);
    return requestHostedDomainCertificate({ endpoint, name, token, csr: csrPem }).pipe(
      Effect.flatMap((chain) => Effect.try({
        // X509Certificate reads the first certificate of the chain: the leaf.
        try: () => ({ name, chain, privateKeyPem, notAfter: new Date(new X509Certificate(chain).validTo) }),
        catch: (cause) => new HostedDnsError({ operation: "request certificate", cause }),
      })),
    );
  }).pipe(Effect.catchTag("HostedDnsError", (error) => {
    const urgent = msLeft === null || msLeft < CERTIFICATE_ALARM_BEFORE_DAYS * 86_400_000;
    return (urgent
      ? Effect.logError(`Wildcard certificate issuance failed with under ${CERTIFICATE_ALARM_BEFORE_DAYS} days left; an operator must look.`, error)
      : Effect.logWarning("Wildcard certificate issuance failed; the current certificate stays.", error)
    ).pipe(Effect.as(null));
  }));
  if (issued === null) return false;
  const { drizzle } = yield* Database;
  yield* drizzle.update(organizationClusterDomain).set({
    encryptedCertificatePrivateKey: (yield* SecretEncryption).encrypt(issued.privateKeyPem),
    certificateChain: issued.chain,
    certificateNotAfter: issued.notAfter,
    updatedAt: sql`now()`,
  }).where(and(eq(organizationClusterDomain.organizationId, organizationId), eq(organizationClusterDomain.name, issued.name)));
  return true;
});

/** A wildcard issued this recently is republished on every sync, in case a publish after its renewal was lost. */
const CERTIFICATE_REPUBLISH_FOR_MS = 86_400_000;

/**
 * Publishes the stored wildcard to the Cluster as `*.name` when the Cluster doesn't serve it, or when it was issued in
 * the last day, so a re-paired Cluster gets it back and a renewal reaches it. `served` is the certificates the probe's
 * frame showed available. False when nothing was published: no certificate yet, the Cluster serves it, or no Cluster.
 */
export const publishClusterDomainCertificate = Effect.fn("ClusterDomain.publishCertificate")(function* (
  organizationId: string,
  served: ReadonlyArray<string>,
) {
  const row = yield* loadClusterDomain(organizationId);
  if (!row?.certificateChain || !row.encryptedCertificatePrivateKey) return false;
  const issuedAt = new Date(new X509Certificate(row.certificateChain).validFrom).getTime();
  const recent = (yield* Clock.currentTimeMillis) - issuedAt < CERTIFICATE_REPUBLISH_FOR_MS;
  if (!recent && served.includes(`*.${row.name}`)) return false;
  return yield* publishToCluster(organizationId, {
    hostname: `*.${row.name}`,
    change: {
      action: "set",
      certificate_chain_pem: row.certificateChain,
      private_key_pem: (yield* SecretEncryption).decrypt(row.encryptedCertificatePrivateKey),
    },
  });
});

/** Every Organization with a Cluster Domain, paired or not: the hourly sync's fan-out, so no lease lapses. */
export const listClusterDomainOrganizationIds = Effect.fn("ClusterDomain.listOrganizationIds")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ id: organizationClusterDomain.organizationId }).from(organizationClusterDomain);
  return rows.map((row) => row.id);
});
