import "@tanstack/react-start/server-only";
import type { Connection, MachineRow, RuntimeView } from "@ployz/sdk";
import { isIP } from "node:net";
import { and, asc, count, desc, eq } from "drizzle-orm";
import { Data, Effect, Schema } from "effect";
import { sha256Hex } from "#/lib/hash.server";
import type { EncryptedSecretValue } from "#/db/tables";
import { organizationClusterDomain } from "#/modules/cluster-domain/tables";
import { clusterSealingKey, enrollmentAllocation, organizationMachine } from "#/modules/machines/tables";
import { organizationPairing } from "#/modules/runtime/tables";
import { readSealingPublicKey } from "#/modules/sealing/sealing-key-read.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

export class PairingSecretDecryptFailure extends Data.TaggedError(
  "PairingSecretDecryptFailure",
)<{ readonly cause: unknown }> {
  readonly publicErrorCategory = "internal" as const;
}

export const decryptPairingSecret = Effect.fn("MachineConnections.decryptPairingSecret")(
  function* (value: EncryptedSecretValue) {
    const encryption = yield* SecretEncryption;
    return yield* Effect.try({
      try: () => encryption.decrypt(value),
      catch: (cause) => new PairingSecretDecryptFailure({ cause }),
    });
  },
);

const CAPABILITY = /^ployz1:([A-Za-z0-9_-]{86})$/;

/** The management public key a `ployz1:` capability carries, as 64 hex digits; null when it isn't one. */
export function managementIdentity(capability: string): string | null {
  const body = CAPABILITY.exec(capability)?.[1];
  return body === undefined ? null : Buffer.from(body, "base64url").subarray(0, 32).toString("hex");
}

/** How long Cloud waits for a Server to answer: a join to the Organization's Cluster, or each Server Forget Servers tries. */
export const SERVER_REACH_TIMEOUT_MS = 10_000;

/**
 * A founding claim younger than this is a Server still joining: joiners wait for it, and Forget Servers doesn't take its
 * pairing away. An older one without a founder doesn't expire; it only stops making others wait.
 */
const FOUNDING_CLAIM_FRESH_MS = 10 * 60_000;

/** Whether the pairing is a founding claim a Server may still be completing. */
export function foundingClaimFresh(pairing: { founderMachineId: string | null; createdAt: Date }, now = new Date()) {
  return pairing.founderMachineId === null && now.getTime() - pairing.createdAt.getTime() < FOUNDING_CLAIM_FRESH_MS;
}

/** The current pairing's generation, which its Machines carry as their cluster key; none while unpaired or being removed. */
export const currentGeneration = Effect.fn("MachineConnections.generation")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [pairing] = yield* drizzle.select({
    encryptedPairingSecret: organizationPairing.encryptedPairingSecret,
    removalStartedAt: organizationPairing.removalStartedAt,
  }).from(organizationPairing).where(eq(organizationPairing.organizationId, organizationId)).limit(1);
  if (!pairing || pairing.removalStartedAt !== null) return null;
  const secret = yield* decryptPairingSecret(pairing.encryptedPairingSecret);
  return sha256Hex(secret);
});

export const witnessPairing = Effect.fn("MachineConnections.witness")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    encryptedPairingSecret: organizationPairing.encryptedPairingSecret,
    removalStartedAt: organizationPairing.removalStartedAt,
    clusterKey: clusterSealingKey.clusterKey,
    publicKey: clusterSealingKey.publicKey,
  }).from(organizationPairing)
    .leftJoin(clusterSealingKey, eq(clusterSealingKey.organizationId, organizationPairing.organizationId))
    .where(eq(organizationPairing.organizationId, organizationId));
  const [pairing] = rows;
  if (!pairing || pairing.removalStartedAt !== null) return null;
  const generation = sha256Hex(yield* decryptPairingSecret(pairing.encryptedPairingSecret));
  return { generation, sealingPublicKey: rows.find(({ clusterKey }) => clusterKey === generation)?.publicKey ?? null };
});

/** The current pairing and the Machine that founded it, once one has; null without a current pairing. */
export const currentFounder = Effect.fn("MachineConnections.founder")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [pairing] = yield* drizzle.select({
    encryptedPairingSecret: organizationPairing.encryptedPairingSecret,
    removalStartedAt: organizationPairing.removalStartedAt,
    founderMachineId: organizationPairing.founderMachineId,
  }).from(organizationPairing).where(eq(organizationPairing.organizationId, organizationId)).limit(1);
  if (!pairing || pairing.removalStartedAt !== null) return null;
  const secret = yield* decryptPairingSecret(pairing.encryptedPairingSecret);
  return { generation: sha256Hex(secret), founder: pairing.founderMachineId };
});

/** How many Servers the current pairing has: the Machines `loadOrganizationConnections` would dial, counted. */
export const countOrganizationMachines = Effect.fn("MachineConnections.count")(function* (organizationId: string) {
  const generation = yield* currentGeneration(organizationId);
  if (generation === null) return 0;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ servers: count() }).from(organizationMachine).where(and(
    eq(organizationMachine.organizationId, organizationId),
    eq(organizationMachine.clusterKey, generation),
  ));
  return row?.servers ?? 0;
});

/**
 * The current pairing's Servers, `countOrganizationMachines`'s, each with the name Cloud holds for it (null until it
 * has seen one), by Machine ID.
 */
export const listOrganizationServers = Effect.fn("MachineConnections.listServers")(function* (organizationId: string) {
  const generation = yield* currentGeneration(organizationId);
  if (generation === null) return [];
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ id: organizationMachine.machineId, name: organizationMachine.machineName })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.clusterKey, generation)))
    .orderBy(asc(organizationMachine.machineId));
});

/** What a dial of `loaded`'s Servers expects of their Cluster: its recorded Sealing Key, else nothing, as before one is. */
export const clusterExpectation = (loaded: { readonly sealingPublicKey: string | null }) =>
  loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey };

/** Logs the Servers a dial left because they run in another Cluster, so it used another of the Organization's. */
export const logForeignServers = (organizationId: string, machineIds: readonly string[]) => machineIds.length === 0 ? Effect.void
  : Effect.logError("A Server Cloud holds a connection for runs in another Cluster; Cloud didn't use it.")
    .pipe(Effect.annotateLogs({ organizationId, machineIds: [...new Set(machineIds)] }));

/**
 * What a dial that hands one of pairing `clusterKey`'s Servers no access, as a Clear or a push target, expects of its
 * Cluster: that pairing's recorded Sealing Key, else nothing. A Server that holds no key yet, or predates keys, still gets the dial;
 * only one holding another Cluster's key is refused.
 */
export const releasingExpectation = Effect.fn("MachineConnections.releasingExpectation")(function* (organizationId: string, clusterKey: string) {
  const sealingPublicKey = (yield* readSealingPublicKey(organizationId, clusterKey)) ?? null;
  return sealingPublicKey === null ? null : { sealingPublicKey, allowUnverified: true };
});

const seenAddresses = new Map<string, { readonly generation: string; readonly addresses: ReadonlyMap<string, readonly string[]> }>();

export const machineAddresses = ({ public_ip, advertised_endpoints }: MachineRow["machine"]) => [...new Set([
  ...(public_ip === null ? [] : [public_ip]),
  ...advertised_endpoints.map((endpoint) => endpoint.slice(0, endpoint.lastIndexOf(":")).replace(/^\[(.*)\]$/u, "$1")),
])].filter((address) => isIP(address) !== 0);

export const recordMachineAddresses = (organizationId: string, generation: string, rows: Pick<RuntimeView, "machines">) => {
  seenAddresses.set(organizationId, { generation, addresses: new Map(rows.machines.map(({ machine }) => [machine.id, machineAddresses(machine)])) });
};

const hasAddresses = Schema.is(Schema.Struct({
  machine: Schema.Struct({ id: Schema.String, public_ip: Schema.NullOr(Schema.String), advertised_endpoints: Schema.Array(Schema.String) }),
}));

const storedAddresses = Effect.fn("MachineConnections.storedAddresses")(function* (organizationId: string, generation: string) {
  const { drizzle } = yield* Database;
  const [allocation] = yield* drizzle.select({ assignments: enrollmentAllocation.assignments }).from(enrollmentAllocation)
    .where(and(eq(enrollmentAllocation.organizationId, organizationId), eq(enrollmentAllocation.clusterKey, generation)));
  const [domain] = yield* drizzle.select({ traffic: organizationClusterDomain.traffic }).from(organizationClusterDomain)
    .where(eq(organizationClusterDomain.organizationId, organizationId));
  const stored = new Map((allocation?.assignments ?? []).filter(hasAddresses).map(({ machine }): [string, string[]] => [machine.id, machineAddresses(machine)]));
  const traffic = domain?.traffic?.kind === "probed" ? domain.traffic : undefined;
  for (const { machineId, address } of [
    ...traffic?.reachable ?? [], ...traffic?.unreachable ?? [], ...traffic?.taken ?? [],
    ...traffic?.down ?? [], ...traffic?.unchecked ?? [], ...traffic?.offline ?? [],
  ]) {
    stored.set(machineId, [...new Set([...stored.get(machineId) ?? [], address])]);
  }
  return stored;
});

export const knownAddresses = (organizationId: string, generation: string) => {
  const seen = seenAddresses.get(organizationId);
  return seen?.generation === generation ? Effect.succeed(seen.addresses) : storedAddresses(organizationId, generation);
};

export const withAddresses = <C extends Connection>(connection: C, addresses: readonly string[] = []): C =>
  addresses.length === 0 ? connection : { ...connection, addresses };

/**
 * Protected candidates are scoped to the current pairing and never browser projections. Each carries its Server's
 * name where Cloud holds one, so a failed connection names the Server.
 */
export const loadOrganizationConnections = Effect.fn("MachineConnections.load")(
  function* (organizationId: string) {
    const { drizzle } = yield* Database;
    const generation = yield* currentGeneration(organizationId);
    if (generation === null) return { kind: "missing" as const };
    const candidates = yield* drizzle.select().from(organizationMachine).where(and(
      eq(organizationMachine.organizationId, organizationId),
      eq(organizationMachine.clusterKey, generation),
    )).orderBy(desc(organizationMachine.isDialEntry), asc(organizationMachine.createdAt), asc(organizationMachine.machineId));
    const known = yield* knownAddresses(organizationId, generation);
    const connections: Connection[] = yield* Effect.forEach(candidates, (candidate) => Effect.gen(function* () {
      const management = yield* decryptPairingSecret(candidate.encryptedCapability);
      return withAddresses(candidate.machineName === null
        ? { management, machine_id: candidate.machineId }
        : { management, machine_id: candidate.machineId, name: candidate.machineName }, known.get(candidate.machineId));
    }));
    // The current pairing's own key only: an Organization key from an earlier pairing names another Cluster.
    const sealingPublicKey = (yield* readSealingPublicKey(organizationId, generation)) ?? null;
    return { kind: "ready" as const, generation, connections, sealingPublicKey };
  },
);
