import "@tanstack/react-start/server-only";
import { INSTALL_COMMAND } from "#/modules/machines/installer";
import crypto from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import type { EncryptedSecretValue } from "#/db/tables";
import { allocateEnrollment, type EnrollmentAssignment, type EnrollmentSnapshot, type MachineId, type MachineName, type RegisterRequest } from "@ployz/sdk";
import { and, eq, gt, isNull, lt, or, sql } from "drizzle-orm";
import { Cause, Effect, Option, Schema } from "effect";
import { sha256Hex } from "#/lib/hash.server";
import {
  enrollmentAllocation,
  organizationMachine,
  machineEnrollmentToken as schemaMachineEnrollmentToken,
} from "#/modules/machines/tables";
import { organizationPairing as schemaOrganizationPairing } from "#/modules/runtime/tables";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess, requireAccessById } from "#/modules/organization/access.server";
import { Ployz, PloyzProviderError, type PloyzSdkError, type PloyzSession, ployzVersion, predatesSealing, RpcError } from "#/modules/runtime/ployz.server";
import { compareVersions, releaseLine } from "#/modules/machines/release-line";
import { ClusterOutOfTime, clusterRead, OrganizationRuntime, SESSION_CLOSE_CLUSTER_MS, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { PostHog } from "#/modules/analytics/posthog.server";
import { ENROLLMENT_TOKEN_TTL_MS, JoinApprovalRequired, MANAGEMENT_CAPABILITY_LENGTH, registerRequestFromEnrollmentIdentity, setupReportAccepted, setupReportProperties, type SetupReport, waitForFounder, type EnrollmentIdentity, type EnrollmentCallback, type EnrollmentCallbackSealing, type CliMintMachineEnrollmentInput, type MintMachineEnrollmentInput, type CliResetPendingEnrollmentInput, type EnrollResponse, type ReadMachineEnrollmentInput, type ResetPendingEnrollmentInput } from "#/modules/machines/enrollment";
import { rustMachineIdSchema } from "#/lib/schema";
import { joinCode } from "#/modules/machines/join-code.server";
import {
  forgetOrganizationSealingKey,
  forgetRecoveryCopies,
  hasRecoveryCopy,
  lockOrganizationSealingKey,
  recordFirstRecoveryBackup,
  recordReportedSealingPublicKey,
} from "#/modules/sealing/sealing-key.server";
import { readSealingPublicKey } from "#/modules/sealing/sealing-key-read.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";
import { requestBillingSync } from "#/modules/billing/billing-sync.server";
import { sendInngestEvent } from "#/modules/inngest/client";
import { observePushTargetRequested } from "#/modules/observe-ingest/observe.events";
import { sealingKeyEnsureRequested } from "#/modules/sealing/sealing.events";
import { requestClusterDomainSync } from "#/modules/cluster-domain/sync-request.server";
import { readTrafficPlan } from "#/modules/organization-setup/organization-setup.server";
import { Database } from "#/server/database.server";
import { approveWith, ENROLLMENT_REFUSALS, refuse } from "#/modules/machines/enrollment-refusals";
import { Conflict, NotFound, Unauthorized, Unavailable, Validation } from "#/server/public-error";
import { revokeOrganizationPairing } from "#/modules/machines/pairing-removal.server";
import { lockOrganizationEnrollment } from "#/modules/machines/pairing-release.server";
import {
  decryptPairingSecret, foundingClaimFresh, loadOrganizationConnections, managementIdentity, SERVER_REACH_TIMEOUT_MS,
  knownAddresses, machineAddresses, withAddresses,
} from "#/modules/runtime/connections.server";
import { checkedNow } from "#/db/tables";
import { keepSetupOutcome, setupFailureWire } from "#/modules/machines/add-server/setup-failure.server";

const TOKEN_PREFIX = "pmet_";

export const CLUSTER_UNREACHABLE = ENROLLMENT_REFUSALS.servers_unreachable;

const unreachable = () => refuse("servers_unreachable");

const admittingServerUnavailable = () => new Unavailable({
  message: "Cloud can't reach the Server handling this join. When it's back online, rerun the same command without --reset.",
  userFacing: true,
});

/** The capability whose refusal says a joiner's Ployz can't keep a Cluster's declared Doors. */
const DOORS_CAPABILITY = "ployz.cluster.doors.v1";

/** The capability whose refusal says a joiner's Ployz can't read a Cluster's registry logins. */
const REGISTRY_LOGIN_CAPABILITY = "ployz.registry.login.v1";

/** A founding stage's answer while Cloud can't reach the Server; the Server retries it until its own wait ends. */
const cantReachServer = (cause: unknown) => new Unavailable({
  message: "Cloud can't reach this Server through the relay or directly.", userFacing: true, cause,
});

/**
 * A Server too old to show which Cluster it belongs to refused completion. Retrying won't help, but the answer stays
 * retryable as every failed completion is, so a CLI that predates this message still says to rerun.
 */
const predatesSealingRefusal = (error: PloyzProviderError) => {
  const release = /runs Ployz (\S+), which can't show/u.exec(error.cause instanceof Error ? error.cause.message : "")?.[1];
  return new Unavailable({
    message: `This Server runs ${release === undefined ? "a Ployz older than 0.3.3" : `Ployz ${release}`}, which can't finish joining `
      + "a cluster that has a Sealing Key. Update ployz where you run ployz server add: "
      + `${INSTALL_COMMAND} (with sudo on the Server). Then rerun ployz server add while a server `
      + "that holds your cluster's key is online.",
    userFacing: true,
    cause: error,
  });
};

/**
 * A connect no Server answered becomes `cantReachServer`: Cloud's timeout ran out, or the SDK says the dial failed, got
 * no status back, or the entry couldn't dial the Server. A Server that refused keeps its error, since retrying won't help.
 */
const unlessAnswered = (error: PloyzProviderError | Cause.TimeoutError) =>
  Cause.isTimeoutError(error) || (error.cause instanceof RpcError && (error.cause.unanswered || error.cause.targetUnreached))
    ? cantReachServer(error)
    : error;

/**
 * A Server that answered Cloud's connection but refused it, as one in another Cluster or too old to show its Cluster
 * does. Still retryable, as every failed enrollment step is, but a Server that answered isn't blamed on the relay.
 */
const refusedConnection = <E>(error: E) => {
  if (!(error instanceof PloyzProviderError) || !(error.cause instanceof RpcError)) return error;
  if (predatesSealing(error)) return predatesSealingRefusal(error);
  return new Unavailable({ message: "This Server refused Cloud's connection.", userFacing: true, cause: error });
};

export function hashEnrollmentToken(token: string) {
  return sha256Hex(token);
}

function randomSecret(prefix: string) {
  return `${prefix}${crypto.randomBytes(32).toString("base64url")}`;
}

function credentialsMatch(expected: string, actual: string) {
  const digest = (value: string) =>
    crypto.createHash("sha256").update(value).digest();
  return crypto.timingSafeEqual(digest(expected), digest(actual));
}

/** The dashboard names an Organization by its URL's slug, the CLI by its ID. */
type OrganizationRef = { readonly organizationSlug: string } | { readonly organizationId: string };

const authorizeEnrollmentOrganization = Effect.fn(
  "MachineEnrollment.authorizeOrganization",
)(function* (actor: Actor, named: OrganizationRef) {
  const { organization } = "organizationId" in named
    ? yield* requireAccessById(actor, named.organizationId, "servers:add")
    : yield* requireAccess(actor, named.organizationSlug, "servers:add");
  return { organization, userId: actor.userId };
});

export const insertEnrollmentToken = Effect.fn("MachineEnrollment.insertToken")(
  function* (input: {
    readonly organizationId: string;
    readonly userId: string;
    /** The first Server it enrolls founds the Cluster with ports 80 and 443 closed. */
    readonly ingressClosed?: boolean;
    readonly installCodeId?: string;
  }) {
    const { drizzle } = yield* Database;
    const token = yield* Effect.sync(() => randomSecret(TOKEN_PREFIX));
    const [issued] = yield* drizzle.insert(schemaMachineEnrollmentToken).values({
      organizationId: input.organizationId,
      createdByUserId: input.userId,
      tokenHash: hashEnrollmentToken(token),
      expiresAt: sql`now() + make_interval(secs => ${ENROLLMENT_TOKEN_TTL_MS / 1000})`,
      ingressClosed: input.ingressClosed ?? false,
      installCodeId: input.installCodeId ?? null,
    }).returning({ id: schemaMachineEnrollmentToken.id, expiresAt: schemaMachineEnrollmentToken.expiresAt });
    if (!issued) return yield* Effect.die("Enrollment token insert returned no row");
    return { id: issued.id, token, expiresAt: issued.expiresAt };
  },
);

const SERVER_RELEASES_TIMEOUT_MS = 3_000;

const serverReleases = Effect.fn("MachineEnrollment.serverReleases")(function* (organizationId: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return [];
  const { machines } = yield* opened.connected.listMachines().pipe(Effect.timeout(SERVER_RELEASES_TIMEOUT_MS));
  return machines.map(({ machine }) => machine.runtime.daemon_version);
}, Effect.scoped, Effect.orElseSucceed(() => []));

function requireSameLine(installs: string, releases: readonly string[]) {
  const line = releaseLine(installs);
  const other = releases.find((release) => {
    const server = releaseLine(release);
    return server !== null && server !== line;
  });
  return other === undefined ? Effect.void : Effect.fail(new Conflict({
    message: `A Server runs Ployz ${other}, which cannot join the same Cluster as Ployz ${installs}. Use a fresh Cluster for this release line.`,
    userFacing: true,
  }));
}

function checkCluster(snapshot: EnrollmentSnapshot) {
  return requireSameLine(ployzVersion(), snapshot.machines.map((machine) => machine.runtime.daemon_version));
}

export const checkInstallVersion = Effect.fn("MachineEnrollment.checkInstallVersion")(function* (organizationId: string, installs: string) {
  const releases = yield* serverReleases(organizationId);
  yield* requireSameLine(installs, releases);
  const newest = releases
    .filter((release) => releaseLine(release) !== null)
    .reduce<string | null>((newest, release) => newest === null || (compareVersions(release, newest) ?? 0) > 0 ? release : newest, null);
  const order = newest === null ? null : compareVersions(installs, newest);
  if (newest === null || order === null || order >= 0) return;
  return yield* new Conflict({
    message: `Your Servers run Ployz ${newest}, and this line would install ${installs}, older than the rest. `
      + "Add the Server with ployz server add from an up-to-date CLI instead.",
    userFacing: true,
  });
});

/** A token founds with the Organization's traffic plan: Cloudflare Tunnel closes ports 80 and 443 on the first Server. */
const issueEnrollmentToken = Effect.fn("MachineEnrollment.issue")(
  function* (actor: Actor, named: OrganizationRef, source: "cli" | "dashboard") {
    const authorization = yield* authorizeEnrollmentOrganization(actor, named);
    const ingressClosed = (yield* readTrafficPlan(authorization.organization.id))?.kind === "tunnel";
    const issued = yield* insertEnrollmentToken({
      organizationId: authorization.organization.id,
      userId: authorization.userId,
      ingressClosed,
    });
    yield* (yield* PostHog).capture({
      userId: authorization.userId,
      organizationId: authorization.organization.id,
      event: "server_enrollment_started",
      properties: { source },
    });
    return { ...issued, ingressClosed };
  },
);

/** The dashboard's install line: one token for one Server, which joins only under its own approval. */
export const mintMachineEnrollment = Effect.fn("MachineEnrollment.mint")(
  function* (actor: Actor, input: MintMachineEnrollmentInput) {
    const { organization } = yield* authorizeEnrollmentOrganization(actor, input);
    yield* checkInstallVersion(organization.id, ployzVersion());
    const { token, expiresAt, ingressClosed } = yield* issueEnrollmentToken(actor, input, "dashboard");
    return { token, expiresAt: expiresAt.toISOString(), ingressClosed };
  },
);

/** The CLI builds its own pasted command, pinned to its own release. */
export const mintCliMachineEnrollment = Effect.fn("MachineEnrollment.mintForCli")(
  function* (actor: Actor, input: CliMintMachineEnrollmentInput) {
    const { id, token, expiresAt } = yield* issueEnrollmentToken(actor, input, "cli");
    return { id, token, expiresAt: expiresAt.toISOString() };
  },
);

/** Whether a Server has finished enrolling with one enrollment token. */
export const readMachineEnrollment = Effect.fn("MachineEnrollment.read")(
  function* (actor: Actor, input: ReadMachineEnrollmentInput) {
    const { drizzle } = yield* Database;
    const { organization } = yield* requireAccessById(actor, input.organizationId, "servers:read");
    const [row] = yield* drizzle
      .select({
        joinedMachineId: schemaMachineEnrollmentToken.joinedMachineId,
        expired: sql<boolean>`${schemaMachineEnrollmentToken.expiresAt} <= ${checkedNow()}`,
        failure: schemaMachineEnrollmentToken.setupFailure,
      })
      .from(schemaMachineEnrollmentToken)
      .where(and(
        eq(schemaMachineEnrollmentToken.id, input.id),
        eq(schemaMachineEnrollmentToken.organizationId, organization.id),
      ))
      .limit(1);
    if (!row) return yield* new NotFound({ message: "Enrollment not found." });
    if (row.joinedMachineId !== null) return { status: "joined" as const, machineId: row.joinedMachineId };
    if (row.expired) return { status: "expired" as const };
    return row.failure === null ? { status: "pending" as const } : { status: "failed" as const, failure: setupFailureWire(row.failure) };
  },
);

/** The first Server to complete enrollment with a token is the one that joined through it. */
const recordJoined = Effect.fn("MachineEnrollment.recordJoined")(
  function* (token: string, machineId: MachineId, { founder }: { readonly founder: boolean }) {
    const { drizzle } = yield* Database;
    const joined = yield* drizzle.update(schemaMachineEnrollmentToken)
      .set({ joinedMachineId: machineId, updatedAt: sql`now()` })
      .where(and(
        eq(schemaMachineEnrollmentToken.tokenHash, hashEnrollmentToken(token)),
        isNull(schemaMachineEnrollmentToken.joinedMachineId),
      ))
      .returning({
        userId: schemaMachineEnrollmentToken.createdByUserId,
        organizationId: schemaMachineEnrollmentToken.organizationId,
      });
    // Credited once, to whoever made the token: a retried completion joins nothing new.
    for (const { userId, organizationId } of joined) {
      yield* (yield* PostHog).capture({ userId, organizationId, event: "server_enrolled", properties: { founder } });
      yield* requestBillingSync(organizationId, "server-joined");
    }
  },
);

/**
 * One setup report becomes one event for whoever made the token, as `server_enrolled` is.
 */
export const recordMachineSetupReport = Effect.fn("MachineEnrollment.recordSetupReport")(
  function* (input: { readonly token: string; readonly report: SetupReport }) {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle
      .select({
        id: schemaMachineEnrollmentToken.id,
        userId: schemaMachineEnrollmentToken.createdByUserId,
        organizationId: schemaMachineEnrollmentToken.organizationId,
        joinedMachineId: schemaMachineEnrollmentToken.joinedMachineId,
        expiresAt: schemaMachineEnrollmentToken.expiresAt,
        now: sql`now()`.mapWith(schemaMachineEnrollmentToken.expiresAt),
      })
      .from(schemaMachineEnrollmentToken)
      .where(eq(schemaMachineEnrollmentToken.tokenHash, hashEnrollmentToken(input.token)))
      .limit(1);
    if (row === undefined || !setupReportAccepted(row, input.report.outcome, row.now)) {
      return yield* new NotFound({ message: "Enrollment not found." });
    }
    yield* keepSetupOutcome(row.id, input.report, row.now);
    yield* (yield* PostHog).capture({
      userId: row.userId,
      organizationId: row.organizationId,
      event: `server_setup_${input.report.outcome}`,
      properties: setupReportProperties(input.report),
    });
  },
);

export const resetPendingOrganizationEnrollment = Effect.fn(
  "MachineEnrollment.resetPending",
)(function* (actor: Actor, input: ResetPendingEnrollmentInput | CliResetPendingEnrollmentInput) {
  const authorization = yield* authorizeEnrollmentOrganization(actor, input);
  return yield* resetPendingEnrollment(authorization.organization.id);
});

/** A live token, the Machine identity that claimed it, if one has, and the Machine that joined through it. */
const loadEnrollmentToken = Effect.fn("MachineEnrollment.loadToken")(
  function* (token: string) {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle
      .select({
        organizationId: schemaMachineEnrollmentToken.organizationId,
        createdByUserId: schemaMachineEnrollmentToken.createdByUserId,
        claimedMachineId: schemaMachineEnrollmentToken.claimedMachineId,
        claimedPublicKey: schemaMachineEnrollmentToken.claimedPublicKey,
        claimedName: schemaMachineEnrollmentToken.claimedName,
        joinDrafter: schemaMachineEnrollmentToken.joinDrafter,
        joinedMachineId: schemaMachineEnrollmentToken.joinedMachineId,
      })
      .from(schemaMachineEnrollmentToken)
      .where(and(
        eq(schemaMachineEnrollmentToken.tokenHash, hashEnrollmentToken(token)),
        gt(schemaMachineEnrollmentToken.expiresAt, checkedNow()),
      ))
      .limit(1);
    if (!row) return yield* new Unauthorized();
    return row;
  },
);

/**
 * Completion belongs to the one Machine that claimed the token, and may repeat after the token is spent:
 * it hands out nothing.
 */
const requireTokenClaimedBy = Effect.fn("MachineEnrollment.requireTokenClaim")(
  function* (token: string, machineId: MachineId) {
    const row = yield* loadEnrollmentToken(token);
    if (row.claimedMachineId === null || row.claimedPublicKey === null) return yield* new Unauthorized();
    if (row.claimedMachineId !== machineId) {
      return yield* refuse("other_server");
    }
    return {
      organizationId: row.organizationId,
      createdByUserId: row.createdByUserId,
      claimedPublicKey: row.claimedPublicKey,
      claimedName: row.claimedName,
      spent: row.joinedMachineId !== null,
      joinDrafter: row.joinDrafter,
    };
  },
);

/** Publication also belongs to the claiming Machine, but only until enrollment completes. */
const requireUnspentClaim = Effect.fn("MachineEnrollment.requireUnspentClaim")(
  function* (token: string, machineId: MachineId) {
    const claim = yield* requireTokenClaimedBy(token, machineId);
    if (claim.spent) return yield* new Unauthorized();
    return claim;
  },
);

export const enrollmentPublicKeys = (keys: Pick<RegisterRequest, "public_key" | "waypost_key">) =>
  Buffer.from([...keys.public_key, ...keys.waypost_key]).toString("base64");

/**
 * Binds the token to one Machine identity before it hands out the Pairing secret. The same identity
 * may claim again to resume until enrollment completes; a failed enrollment keeps the token spent.
 * It locks the token first, so the expiry check follows any wait, even behind a release that locked it and changed nothing.
 */
const claimEnrollmentToken = Effect.fn("MachineEnrollment.claimToken")(
  function* (token: string, identity: { readonly machineId: MachineId; readonly publicKeys: string; readonly name: MachineName }) {
    const { drizzle } = yield* Database;
    const scope = eq(schemaMachineEnrollmentToken.tokenHash, hashEnrollmentToken(token));
    yield* drizzle.select({ tokenHash: schemaMachineEnrollmentToken.tokenHash }).from(schemaMachineEnrollmentToken).where(scope).for("update");
    const [claimed] = yield* drizzle.update(schemaMachineEnrollmentToken)
      .set({
        claimedMachineId: identity.machineId,
        claimedPublicKey: identity.publicKeys,
        claimedName: identity.name,
        claimedAt: sql`coalesce(${schemaMachineEnrollmentToken.claimedAt}, now())`,
        updatedAt: sql`now()`,
      })
      .where(and(
        scope,
        gt(schemaMachineEnrollmentToken.expiresAt, checkedNow()),
        isNull(schemaMachineEnrollmentToken.joinedMachineId),
        or(
          isNull(schemaMachineEnrollmentToken.claimedMachineId),
          and(
            eq(schemaMachineEnrollmentToken.claimedMachineId, identity.machineId),
            eq(schemaMachineEnrollmentToken.claimedPublicKey, identity.publicKeys),
          ),
        ),
      ))
      .returning({ organizationId: schemaMachineEnrollmentToken.organizationId });
    if (!claimed) return yield* new Unauthorized();
  },
);

type PairingRow = Pick<
  typeof schemaOrganizationPairing.$inferSelect,
  "encryptedPairingSecret" | "founderPublicKey" | "founderMachineId" | "founderClaimMachineId" | "removalStartedAt" | "createdAt"
>;

const organizationPairingProjection = {
  encryptedPairingSecret: schemaOrganizationPairing.encryptedPairingSecret,
  founderPublicKey: schemaOrganizationPairing.founderPublicKey,
  founderClaimMachineId: schemaOrganizationPairing.founderClaimMachineId,
  founderMachineId: schemaOrganizationPairing.founderMachineId,
  removalStartedAt: schemaOrganizationPairing.removalStartedAt,
  createdAt: schemaOrganizationPairing.createdAt,
  founderPublication: schemaOrganizationPairing.founderPublication,
  founderClaimTokenHash: schemaOrganizationPairing.founderClaimTokenHash,
};

const loadPairingRow = Effect.fn("MachineEnrollment.loadPairing")(
  function* (organizationId: string) {
    const { drizzle } = yield* Database;
    return yield* drizzle
      .select(organizationPairingProjection)
      .from(schemaOrganizationPairing)
      .where(eq(schemaOrganizationPairing.organizationId, organizationId))
      .limit(1);
  },
);

export const reserveEnrollmentAssignment = Effect.fn(
  "MachineEnrollment.reserveAssignment",
)(function* (input: {
  organizationId: string;
  pairing: string;
  identity: RegisterRequest;
  snapshot: EnrollmentSnapshot;
}) {
  const database = yield* Database;
  const clusterKey = sha256Hex(input.pairing);
  return yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const scope = and(
      eq(enrollmentAllocation.organizationId, input.organizationId),
      eq(enrollmentAllocation.clusterKey, clusterKey),
    );
    yield* drizzle.insert(enrollmentAllocation).values({
      organizationId: input.organizationId, clusterKey, assignments: [],
    }).onConflictDoNothing();
    const [history] = yield* drizzle.select().from(enrollmentAllocation)
      .where(scope).for("update");
    if (!history) return yield* Effect.die("Enrollment allocation history disappeared");
    const id = input.identity.machine_id;
    const saved = history.assignments.find((assignment) => assignment.machine.id === id);
    const joined = input.snapshot.machines.some((machine) => machine.id === id);
    const conflict = refuse(joined ? "already_joined" : "allocation_conflict");
    const publicKeys = enrollmentPublicKeys(input.identity);
    if ((saved && enrollmentPublicKeys(saved.request) !== publicKeys)
      || input.snapshot.machines.some((machine) => machine.id === id && enrollmentPublicKeys(machine) !== publicKeys)) {
      return yield* conflict;
    }
    const retryBeforeJoining = () => saved !== undefined && !joined
      ? allocateEnrollment(
        { ...input.identity, assigned_subnet: saved.machine.subnet },
        input.snapshot,
        history.assignments.filter((other) => other !== saved),
      )
      : undefined;
    const assignment = yield* Effect.try({
      try: () => {
        try {
          return allocateEnrollment(input.identity, input.snapshot, history.assignments);
        } catch (error) {
          const replaced = retryBeforeJoining();
          if (replaced === undefined) throw error;
          return replaced;
        }
      },
      catch: () => conflict,
    });
    if (saved === undefined || !isDeepStrictEqual(saved, assignment)) {
      // ponytail: rewrite the scoped history; normalize rows if enrollment volume makes this costly.
      yield* drizzle.update(enrollmentAllocation).set({
        assignments: [...history.assignments.filter((other) => other !== saved), assignment],
      }).where(scope);
    }
    return assignment;
  }));
});

/** A founder that gives up the Organization's key, by a token whose maker may still remove Servers, names it exactly. */
const requireAbandonable = Effect.fn("MachineEnrollment.requireAbandonable")(function* (
  organizationId: string, abandons: { readonly publicKey: string; readonly by: string },
  organizationKey: { readonly publicKey: string } | undefined,
) {
  yield* requireAccessById({ userId: abandons.by }, organizationId, "servers:remove");
  if (organizationKey?.publicKey !== abandons.publicKey) return yield* refuse("sealing_key_not_awaited");
});

/** Whether a Server outside the Cluster can still be given the Organization's key: a backup or a copy holds it. */
const recoverable = (organizationId: string, organizationKey: { readonly publicKey: string; readonly recoveryBlob: string | null }) =>
  organizationKey.recoveryBlob !== null ? Effect.succeed(true) : hasRecoveryCopy(organizationId, organizationKey.publicKey);

/**
 * A founder recovers the Organization's key while a backup or a copy holds it, whatever it seals: older bucket backups
 * may need it. Only one whose command abandons that exact key makes a new one; Cloud forgets nothing until it commits.
 */
const foundingRecovery = Effect.fn("MachineEnrollment.foundingRecovery")(function* (
  organizationId: string, abandons: { readonly publicKey: string; readonly by: string } | undefined,
) {
  const organizationKey = yield* lockOrganizationSealingKey(organizationId);
  if (abandons !== undefined) {
    yield* requireAbandonable(organizationId, abandons, organizationKey);
    return { kind: "back_up" as const };
  }
  if (organizationKey === undefined || !(yield* recoverable(organizationId, organizationKey))) return { kind: "back_up" as const };
  return { kind: "seed" as const, expectedPublicKey: organizationKey.publicKey, backup: organizationKey.recoveryBlob };
});

const enrolledInPairing = Effect.fn("MachineEnrollment.enrolledInPairing")(function* (
  organizationId: string, machineId: MachineId, secret: string,
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ machineId: organizationMachine.machineId }).from(organizationMachine).where(and(
    eq(organizationMachine.organizationId, organizationId),
    eq(organizationMachine.clusterKey, hashEnrollmentToken(secret)),
    eq(organizationMachine.machineId, machineId),
  )).limit(1);
  return row !== undefined;
});

const claimOrLoadEnrollment = Effect.fn("MachineEnrollment.claimOrLoad")(
  function* (input: {
    token: string;
    organizationId: string;
    publicKeys: string;
    machineId: MachineId;
    name: MachineName;
    abandons: { readonly publicKey: string; readonly by: string } | undefined;
  }) {
    const database = yield* Database;
    const encryption = yield* SecretEncryption;
    const secret = randomSecret("ppair_");
    return yield* database.transaction(
      Effect.gen(function* () {
        yield* lockOrganizationEnrollment(input.organizationId);
        const { drizzle } = yield* Database;
        const [claimed] = yield* drizzle
          .insert(schemaOrganizationPairing)
          .values({
            organizationId: input.organizationId,
            encryptedPairingSecret: encryption.encrypt(secret),
            founderPublicKey: input.publicKeys,
            founderClaimMachineId: input.machineId,
            founderClaimTokenHash: hashEnrollmentToken(input.token),
          })
          .onConflictDoNothing()
          .returning({
            organizationId: schemaOrganizationPairing.organizationId,
          });
        if (claimed) {
          yield* claimEnrollmentToken(input.token, input);
          return {
            kind: "initialize" as const,
            resumed: false,
            pairing: { secret },
            recovery: yield* foundingRecovery(input.organizationId, input.abandons),
          };
        }

        const [current] = yield* drizzle
          .select(organizationPairingProjection)
          .from(schemaOrganizationPairing)
          .where(
            eq(schemaOrganizationPairing.organizationId, input.organizationId),
          )
          .for("update");
        if (!current) return yield* Effect.die("Organization enrollment disappeared");
        if (current.removalStartedAt !== null) {
          return yield* refuse("removal_pending");
        }
        const pairing = {
          secret: yield* decryptPairingSecret(current.encryptedPairingSecret),
        };
        // A founder that Cloud dropped since it founded was forgotten: it joins again like any other Server.
        if (current.founderClaimMachineId === input.machineId
          && (current.founderMachineId === null || (yield* enrolledInPairing(input.organizationId, current.founderMachineId, pairing.secret)))) {
          if (current.founderPublicKey !== input.publicKeys) return yield* refuse("other_server");
          yield* claimEnrollmentToken(input.token, input);
          return {
            kind: "initialize" as const,
            resumed: true,
            pairing,
            // A founder that already committed reruns as itself: what its command abandoned is already gone.
            recovery: yield* foundingRecovery(input.organizationId, current.founderMachineId === null ? input.abandons : undefined),
          };
        }
        if (current.founderMachineId) {
          // Only a founder gives up the Organization's key: a join that names one would register with no key to give up.
          if (input.abandons !== undefined) return yield* refuse("founded_elsewhere");
          yield* claimEnrollmentToken(input.token, input);
          return { kind: "ready" as const, pairing };
        }
        return { kind: "pending" as const, fresh: foundingClaimFresh(current) };
      }),
    );
  },
);

/**
 * Open a session and read its enrollment snapshot within the CLI's request timeout.
 * A join in progress must use the named Server even when another Server answers.
 */
export const observeClusterEnrollment = Effect.fn("MachineEnrollment.observeCluster")(function* (organizationId: string, admittingMachineId?: MachineId) {
  const entry = admittingMachineId === undefined ? undefined : { only: admittingMachineId };
  const opened = yield* (yield* OrganizationRuntime).open(organizationId, entry, { shared: true });
  if (opened.status === "unreachable") return { kind: "unreachable" as const };
  if (opened.status === "no_connection") return { kind: "no_connection" as const };
  return { kind: "joined" as const, session: opened.connected, snapshot: yield* opened.connected.observeEnrollment().pipe(clusterRead) };
}, Effect.catchIf((error) => error instanceof ClusterOutOfTime, () => Effect.succeed({ kind: "unreachable" as const })),
withClusterBudget(SERVER_REACH_TIMEOUT_MS));

export const enrollMachine = Effect.fn("MachineEnrollment.enrollMachine")(
  function* (input: { token: string; identity: EnrollmentIdentity }) {
    const request = registerRequestFromEnrollmentIdentity(input.identity);
    const publicKeys = enrollmentPublicKeys(request);
    const token = yield* loadEnrollmentToken(input.token);
    if (token.joinedMachineId !== null || (token.claimedMachineId !== null
      && (token.claimedMachineId !== input.identity.machineId || token.claimedPublicKey !== publicKeys))) {
      return yield* new Unauthorized();
    }
    const claim = {
      token: input.token,
      organizationId: token.organizationId,
      publicKeys,
      machineId: input.identity.machineId,
      name: input.identity.name,
      abandons: input.identity.abandonsSealingKey === undefined
        ? undefined
        : { publicKey: input.identity.abandonsSealingKey, by: token.createdByUserId },
    };
    const state = yield* claimOrLoadEnrollment(claim);

    if (state.kind === "initialize") {
      return {
        kind: "initialize" as const,
        resumed: state.resumed,
        pairing: state.pairing,
        storage: request.storage,
        recovery: state.recovery,
      } satisfies EnrollResponse;
    }
    // Another Server is founding: wait while it may still finish; an old claim may be a founder that was deleted.
    if (state.kind === "pending") return state.fresh ? waitForFounder() : yield* unreachable();

    const { pairing } = state;
    return yield* Effect.scoped(Effect.gen(function* () {
      const access = yield* loadOrganizationConnections(token.organizationId);
      // A founder whose connection Cloud doesn't hold can't be joined through.
      if (access.kind === "missing" || access.connections.length === 0) return yield* unreachable();
      if (access.generation !== hashEnrollmentToken(pairing.secret)) {
        return yield* refuse("attempt_replaced");
      }
      if (token.joinDrafter && token.joinDrafter.generation !== access.generation) return yield* refuse("attempt_replaced");
      const admittingMachineId = input.identity.admittingMachineId ?? token.joinDrafter?.machineId;
      if (admittingMachineId !== undefined && !access.connections.some((connection) => connection.machine_id === admittingMachineId)) {
        return yield* admittingServerUnavailable();
      }
      const observed = yield* observeClusterEnrollment(token.organizationId, admittingMachineId);
      if (observed.kind !== "joined") {
        if (admittingMachineId !== undefined) return yield* admittingServerUnavailable();
        return yield* (observed.kind === "no_connection" ? refuse("attempt_replaced") : unreachable());
      }
      const { session, snapshot } = observed;
      yield* checkCluster(snapshot);
      const drafter = admittingMachineId ?? session.entryMachine();
      if (!drafter || !access.connections.some((connection) => connection.machine_id === drafter)) return yield* unreachable();
      const database = yield* Database;
      const assignment = yield* database.transaction(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        const [current] = yield* drizzle.select(organizationPairingProjection).from(schemaOrganizationPairing)
          .where(eq(schemaOrganizationPairing.organizationId, token.organizationId)).for("update");
        if (!current || current.removalStartedAt !== null || !credentialsMatch(yield* decryptPairingSecret(current.encryptedPairingSecret), pairing.secret)) {
          return yield* refuse("attempt_replaced");
        }
        const live = yield* requireUnspentClaim(input.token, input.identity.machineId);
        if (live.organizationId !== token.organizationId || live.claimedPublicKey !== publicKeys) return yield* new Unauthorized();
        if (live.joinDrafter && live.joinDrafter.generation !== access.generation) return yield* refuse("attempt_replaced");
        if (!input.identity.admittingMachineId && live.joinDrafter && live.joinDrafter.machineId !== drafter) {
          return yield* new Unavailable({
            message: "Another request started this join. Rerun the same command without --reset.",
            userFacing: true,
          });
        }
        if (!live.joinDrafter) {
          yield* drizzle.update(schemaMachineEnrollmentToken)
            .set({ joinDrafter: { generation: access.generation, machineId: drafter } })
            .where(eq(schemaMachineEnrollmentToken.tokenHash, hashEnrollmentToken(input.token)));
        }
        return yield* reserveEnrollmentAssignment({
          organizationId: token.organizationId, pairing: pairing.secret,
          identity: request, snapshot,
        });
      }));
      // A confirmation reply can be lost after admission. Only the admitting Server can return its restrictions.
      const joined = snapshot.machines.find((machine) => machine.id === assignment.machine.id);
      const registration = joined && input.identity.joinConfirmation === undefined
        ? { assigned_machine: joined }
        : yield* session.register(dispatched(assignment, input.identity)).pipe(Effect.catchTag("PloyzProviderError", (error) => {
          const needsApproval = Schema.is(Schema.Struct({
            code: Schema.Literal("forbidden"),
            details: Schema.Struct({ capability: Schema.Literal("ployz.machine.join.device-approval.v1") }),
          }))(error.cause);
          const alreadyAdmitted = Schema.is(Schema.Struct({
            details: Schema.Struct({ reason: Schema.Literal("join_already_admitted") }),
          }))(error.cause);
          const forgotten = Schema.is(Schema.Struct({
            details: Schema.Struct({ reason: Schema.Literal("member_removed") }),
          }))(error.cause);
          const cannotKeepDoors = Schema.is(Schema.Struct({
            details: Schema.Struct({ capability: Schema.Literal(DOORS_CAPABILITY) }),
          }))(error.cause);
          const cannotReadLogins = Schema.is(Schema.Struct({
            details: Schema.Struct({ capability: Schema.Literal(REGISTRY_LOGIN_CAPABILITY) }),
          }))(error.cause);
          const identityConflict = Schema.is(Schema.Struct({
            details: Schema.Struct({ reason: Schema.Literal("identity_conflict") }),
          }))(error.cause);
          return Effect.fail(forgotten
            ? refuse("forgotten")
            : cannotKeepDoors
            ? refuse("cannot_keep_doors")
            : cannotReadLogins
            ? refuse("cannot_read_logins")
            : identityConflict
            ? refuse("identity_conflict")
            : alreadyAdmitted
            ? refuse("join_already_admitted")
            : needsApproval
              ? new JoinApprovalRequired({
                message: approveWith(input.identity.firstKey, joinCode(assignment.machine.id, assignment.machine.public_key, assignment.machine.waypost_key)),
              })
              : error);
        }));
      return { kind: "join" as const, pairing, storage: request.storage, registration } satisfies EnrollResponse;
    }));
  },
);

/**
 * The assignment as Register carries it: the joiner's capability claim (empty when it claims nothing), its join
 * confirmation and the key it waits for. None is part of the saved assignment, so a retry compares what Cloud allocated,
 * not what the joiner says.
 */
const dispatched = (assignment: EnrollmentAssignment, identity: EnrollmentIdentity): EnrollmentAssignment => {
  const request: RegisterRequest = { ...assignment.request, capabilities: [...identity.capabilities ?? []] };
  if (identity.joinConfirmation !== undefined) request.join_confirmation = identity.joinConfirmation;
  if (identity.firstKey !== undefined) request.first_key = identity.firstKey;
  if (identity.approvesJoin === true) request.adding_cli_approves = true;
  return { ...assignment, request };
};

/** The Cluster lists verified assignments even before their Server profiles arrive. */
const joinedOrganizationCluster = (snapshot: EnrollmentSnapshot, machineId: MachineId, claimedPublicKeys: string) =>
  snapshot.machines.some((machine) => machine.id === machineId && enrollmentPublicKeys(machine) === claimedPublicKeys);

/** A joiner the Organization's Cluster doesn't list as joined yet, or can't be asked about; the CLI retries a 503. */
const notJoinedYet = () => new Unavailable({
  message: "Cloud doesn't see this Server joined to the Organization's Servers yet. Retrying.", userFacing: true,
});

/** `machineId` holds the Founding Claim and no founder is committed yet. */
const isFounding = (pairing: PairingRow, machineId: MachineId) =>
  pairing.founderMachineId === null && pairing.founderClaimMachineId === machineId;

/** Cluster time for a founder's freshness reads, inside the CLI's 15s wait for a founding stage. */
const FRESHNESS_CLUSTER_MS = 2_000;

export const CLUSTER_NOT_FRESH = ENROLLMENT_REFUSALS.cluster_not_fresh;

const notFresh = () => refuse("cluster_not_fresh");

/** A freshness read Cloud couldn't finish: an unanswered one says Cloud can't reach the Server, as its connect does. */
const freshnessRead = <A>(read: Effect.Effect<A, PloyzSdkError>) => clusterRead(read).pipe(Effect.mapError((error) =>
  error instanceof ClusterOutOfTime ? cantReachServer(error)
    : error._tag === "PloyzProviderError" ? unlessAnswered(error) : error));

/** What a founder's Server reports about its Cluster. Like any operational RPC, the reads activate the session's credential. */
const readCluster = Effect.fn("MachineEnrollment.readCluster")(function* (session: PloyzSession) {
  const details = yield* freshnessRead(session.inspect());
  const snapshot = yield* freshnessRead(session.observeEnrollment());
  yield* checkCluster(snapshot);
  return { details, snapshot };
});

const isFreshCluster = (
  { details, snapshot }: Effect.Success<ReturnType<typeof readCluster>>, machineId: MachineId, claimedPublicKeys: string, connected: boolean,
) => {
  // A founder trusts the Device its First Key names as a `device-` slot from its founding, and its own operator can approve
  // another; on a Server that is its Cluster's only Machine, that's theirs to do.
  const cloudFilled = (label: string) => label === "cloud" || label.startsWith("device-") || (connected && label.startsWith("cli-"));
  return details.id === machineId
    && details.management_clients.every(cloudFilled)
    && snapshot.machines.length === 1
    && snapshot.machines[0]?.id === machineId
    && enrollmentPublicKeys(snapshot.machines[0]) === claimedPublicKeys;
};

/**
 * Lets go of a founding attempt refused before Cloud held any connection into its Server: the Organization starts over
 * with another Server, and the claimant's tokens stop working. Kept when the attempt moved on, or when Cloud holds a
 * connection, which resetting the attempt revokes instead.
 */
const releaseRefusedClaim = Effect.fn("MachineEnrollment.releaseRefusedClaim")(function* (
  organizationId: string, machineId: MachineId, encryptedPairingSecret: EncryptedSecretValue, token: string,
) {
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    yield* lockOrganizationEnrollment(organizationId);
    const { drizzle } = yield* Database;
    const [pairing] = yield* drizzle.select(organizationPairingProjection).from(schemaOrganizationPairing)
      .where(eq(schemaOrganizationPairing.organizationId, organizationId)).for("update");
    // Only the token that acquired the claim lets go of it: another token can resume the same identity.
    if (!pairing || pairing.removalStartedAt !== null || !isFounding(pairing, machineId)
      || pairing.founderClaimTokenHash !== hashEnrollmentToken(token)
      || !isDeepStrictEqual(pairing.encryptedPairingSecret, encryptedPairingSecret)) return "moved" as const;
    const [held] = yield* drizzle.select({ machineId: organizationMachine.machineId }).from(organizationMachine)
      .where(eq(organizationMachine.organizationId, organizationId)).limit(1);
    if (held) return "connected" as const;
    yield* drizzle.delete(schemaOrganizationPairing).where(eq(schemaOrganizationPairing.organizationId, organizationId));
    yield* drizzle.update(schemaMachineEnrollmentToken).set({ expiresAt: sql`now()`, updatedAt: sql`now()` }).where(and(
      eq(schemaMachineEnrollmentToken.organizationId, organizationId),
      eq(schemaMachineEnrollmentToken.claimedMachineId, machineId),
      isNull(schemaMachineEnrollmentToken.joinedMachineId),
    ));
    return "released" as const;
  }));
});

/**
 * How long a founder publication's turn lasts if it never finishes: past its connect, reads and close, which Cloud bounds
 * well inside the CLI's 15s, so a turn lapses only for a publication that died or stalled. The save's fence keeps a
 * stalled one from saving after another took over.
 */
const PUBLICATION_TURN_MS = 30_000;

/** Ends founder publication `turn` if it is still the pairing's; a later turn or a released pairing stays as it is. */
const endPublicationTurn = (organizationId: string, turn: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  yield* drizzle.update(schemaOrganizationPairing).set({ founderPublication: null, founderPublicationUntil: null }).where(and(
    eq(schemaOrganizationPairing.organizationId, organizationId),
    eq(schemaOrganizationPairing.founderPublication, turn),
  ));
});

/** A founder publication that found another's turn running; the CLI retries a 503. */
const publicationBusy = () => new Unavailable({ message: "Another enrollment step is verifying this Server. Retrying.", userFacing: true });

/** `machineId` enrolled in this attempt under the public keys that claimed the token. */
const requireEnrollmentMachine = Effect.fn("MachineEnrollment.requireMachine")(function* (
  organizationId: string, pairing: PairingRow, secret: string, machineId: MachineId, claimedPublicKeys: string,
) {
  const notOwned = refuse("other_server");
  if (pairing.founderClaimMachineId === machineId) {
    if (pairing.founderPublicKey !== claimedPublicKeys) return yield* notOwned;
    return undefined;
  }
  const { drizzle } = yield* Database;
  const [allocation] = yield* drizzle.select().from(enrollmentAllocation).where(and(
    eq(enrollmentAllocation.organizationId, organizationId),
    eq(enrollmentAllocation.clusterKey, hashEnrollmentToken(secret)),
  ));
  const assignment = allocation?.assignments.find((saved) => saved.machine.id === machineId);
  if (!pairing.founderMachineId || !assignment
    || enrollmentPublicKeys(assignment.machine) !== claimedPublicKeys) {
    return yield* notOwned;
  }
  return assignment.machine;
});

/**
 * Lets go of a Founding Claim its Server refused to found under, as a refused first publication does. Only the claimant
 * of an uncommitted founding that Cloud holds no connection for can let go of it.
 */
export const releaseFoundingClaim = Effect.fn("MachineEnrollment.releaseFoundingClaim")(
  function* (input: { token: string; machineId: MachineId; pairingCredential: string }) {
    const token = yield* requireUnspentClaim(input.token, input.machineId);
    const [pairing] = yield* loadPairingRow(token.organizationId);
    if (!pairing || !isFounding(pairing, input.machineId) || pairing.founderPublicKey !== token.claimedPublicKey
      || !credentialsMatch(yield* decryptPairingSecret(pairing.encryptedPairingSecret), input.pairingCredential)) {
      return yield* refuse("no_founding");
    }
    const released = yield* releaseRefusedClaim(token.organizationId, input.machineId, pairing.encryptedPairingSecret, input.token);
    if (released !== "released") {
      return yield* refuse("founding_moved_on");
    }
    return { machineId: input.machineId, released: true as const };
  },
);

/** Publish under the current claim; verify rotated credentials before replacing them. */
export const publishMachineEnrollment = Effect.fn("MachineEnrollment.publishCandidate")(
  function* (input: { token: string; machineId: MachineId; pairingCredential: string; capability: string }) {
    if (input.capability.length === 0 || input.capability.length > MANAGEMENT_CAPABILITY_LENGTH) {
      return yield* new Validation({ message: "Invalid Machine connection capability." });
    }
    const token = yield* requireUnspentClaim(input.token, input.machineId);
    const database = yield* Database;
    const encryption = yield* SecretEncryption;
    const identity = managementIdentity(input.capability);
    /**
     * `verified` once the Machine answered on this capability: the saved capability it replaces, if any, and the founder
     * publication turn it verified in.
     */
    const publish = (verified?: { readonly iv: string | undefined; readonly turn: string | undefined }) => database.transaction(Effect.gen(function* () {
      const expectedIv = verified?.iv;
      const { drizzle } = yield* Database;
      const [pairing] = yield* drizzle.select(organizationPairingProjection)
        .from(schemaOrganizationPairing)
        .where(eq(schemaOrganizationPairing.organizationId, token.organizationId)).for("update");
      yield* requireUnspentClaim(input.token, input.machineId);
      if (!pairing) return yield* refuse("attempt_replaced");
      if (pairing.removalStartedAt !== null) return yield* refuse("removal_pending");
      const secret = yield* decryptPairingSecret(pairing.encryptedPairingSecret);
      if (!credentialsMatch(secret, input.pairingCredential)) {
        return yield* refuse("attempt_replaced");
      }
      const joiner = yield* requireEnrollmentMachine(token.organizationId, pairing, secret, input.machineId, token.claimedPublicKey);
      if (verified?.turn !== undefined) {
        // A turn that lapsed may have been taken since: whatever this one verified is no longer the newest.
        if (pairing.founderPublication !== verified.turn) {
          return yield* refuse("connection_changed");
        }
        yield* endPublicationTurn(token.organizationId, verified.turn);
      }
      const scope = and(
        eq(organizationMachine.organizationId, token.organizationId),
        eq(organizationMachine.machineId, input.machineId),
      );
      const clusterKey = hashEnrollmentToken(secret);
      const founding = isFounding(pairing, input.machineId);
      // A founder's freshness reads activate its credential before Cloud saves it, so its publications take turns, none
      // waiting: the last to activate a credential is the last to save one.
      const verification = (iv: string | undefined) => Effect.gen(function* () {
        if (!founding) return { iv, founding, encryptedPairingSecret: pairing.encryptedPairingSecret, turn: undefined, joiner };
        const turn = crypto.randomUUID();
        const [taken] = yield* drizzle.update(schemaOrganizationPairing).set({
          founderPublication: turn,
          founderPublicationUntil: sql`clock_timestamp() + ${PUBLICATION_TURN_MS} * interval '1 millisecond'`,
        }).where(and(
          eq(schemaOrganizationPairing.organizationId, token.organizationId),
          or(isNull(schemaOrganizationPairing.founderPublication), lt(schemaOrganizationPairing.founderPublicationUntil, checkedNow())),
        )).returning({ organizationId: schemaOrganizationPairing.organizationId });
        if (!taken) return yield* publicationBusy();
        return { iv, founding, encryptedPairingSecret: pairing.encryptedPairingSecret, turn, joiner };
      });
      const [saved] = yield* drizzle.select().from(organizationMachine).where(scope);
      if (expectedIv !== undefined && (saved?.clusterKey !== clusterKey || saved.encryptedCapability.iv !== expectedIv)) {
        return yield* refuse("connection_changed");
      }
      if (saved?.clusterKey === clusterKey) {
        const previous = yield* decryptPairingSecret(saved.encryptedCapability);
        if (credentialsMatch(previous, input.capability)) return null;
        // A Machine keeps its management key across rotations; a new key would hand Cloud's credential to another endpoint.
        if (managementIdentity(previous) !== identity) {
          return yield* refuse("identity_changed");
        }
        if (verified === undefined) return yield* verification(saved.encryptedCapability.iv);
        // Verified while no connection was saved: a racing publication saved this one since, unverified against it.
        if (verified.iv === undefined) {
          return yield* refuse("connection_changed");
        }
        yield* drizzle.update(organizationMachine).set({
          encryptedCapability: encryption.encrypt(input.capability), managementIdentity: identity, pushTarget: null,
          machineName: token.claimedName ?? saved.machineName, updatedAt: sql`now()`,
        }).where(scope);
      } else {
        // Before Cloud holds a connection into it, a founder's Cluster is checked fresh, and a joiner is checked joined.
        if (verified === undefined) return yield* verification(undefined);
        yield* drizzle.insert(organizationMachine).values({
          organizationId: token.organizationId, machineId: input.machineId,
          clusterKey, encryptedCapability: encryption.encrypt(input.capability), managementIdentity: identity, pushTarget: null,
          machineName: token.claimedName, isDialEntry: pairing.founderClaimMachineId === input.machineId,
        }).onConflictDoUpdate({ target: [organizationMachine.organizationId, organizationMachine.machineId],
          set: {
            clusterKey, encryptedCapability: encryption.encrypt(input.capability), managementIdentity: identity, pushTarget: null,
            machineName: sql`coalesce(excluded.machine_name, ${organizationMachine.machineName})`,
            isDialEntry: pairing.founderClaimMachineId === input.machineId, updatedAt: sql`now()`,
          },
        });
      }
      return null;
    }));
    // A turn is ended however the publication that took it ends, a cancelled request included.
    const refused = yield* Effect.acquireUseRelease(publish(), (verify) => Effect.gen(function* () {
      if (verify === null) return false;
      const saving = { iv: verify.iv, turn: verify.turn };
      // Shared negotiation confirms the intended Machine; no row lock spans the network call. Cloud times the connect
      // itself, since the SDK's own deadline fails like any cancellation.
      return yield* Effect.scoped(Effect.gen(function* () {
        const ployz = yield* Ployz;
        const addresses = verify.joiner === undefined
          ? (yield* knownAddresses(token.organizationId, hashEnrollmentToken(input.pairingCredential))).get(input.machineId)
          : machineAddresses(verify.joiner);
        const connection = withAddresses({ machine_id: input.machineId, management: input.capability }, addresses);
        const connect = ployz.connect({ connections: [connection] }, { closeWithin: clusterRead })
          .pipe(Effect.timeout(SERVER_REACH_TIMEOUT_MS), Effect.mapError(unlessAnswered));
        if (!verify.founding) {
          // A joiner's completion trusts this check rather than dialing it again: Cloud's connection reaches this Machine
          // in the pairing's Cluster, holding its recorded Sealing Key once the pairing has one. Only a Server that can't
          // show its key in its handshake is asked by Inspect, which activates the new credential; Cloud's sessions
          // refuse such a Server anyway.
          const sealingPublicKey = (yield* readSealingPublicKey(token.organizationId, hashEnrollmentToken(input.pairingCredential))) ?? null;
          const reach = ployz.connect(sealingPublicKey === null ? { connections: [connection] } : { connections: [connection], expect: { sealingPublicKey } }, { closeWithin: clusterRead })
            .pipe(Effect.timeout(SERVER_REACH_TIMEOUT_MS), Effect.mapError(unlessAnswered), Effect.mapError(refusedConnection));
          // Cloud dials an Organization through any Server it holds a connection for, so the Organization's own Cluster
          // must have seen this one join before Cloud keeps its connection. Both are asked at once, so the two deadlines
          // overlap inside the CLI's request.
          const [, observed] = yield* Effect.all([reach, observeClusterEnrollment(token.organizationId)], { concurrency: "unbounded" });
          if (observed.kind === "no_connection") return yield* refuse("attempt_replaced");
          if (observed.kind === "unreachable") return yield* notJoinedYet();
          yield* checkCluster(observed.snapshot);
          if (!joinedOrganizationCluster(observed.snapshot, input.machineId, token.claimedPublicKey)) return yield* notJoinedYet();
          yield* publish(saving);
          return false;
        }
        const session = yield* connect;
        const connected = verify.iv !== undefined;
        // The first read may have activated this credential before a later one failed: a refresh keeps the one that works,
        // as main saved a refresh once negotiated. A first publication saves nothing whose Cluster it didn't see.
        const cluster = yield* readCluster(session).pipe(
          withClusterBudget(FRESHNESS_CLUSTER_MS),
          Effect.onError(() => connected
            ? publish(saving).pipe(Effect.ignoreCause({ log: true, message: "Founder's credential not saved after a failed read" }))
            : Effect.void),
        );
        if (isFreshCluster(cluster, input.machineId, token.claimedPublicKey, connected)) {
          yield* publish(saving);
          return false;
        }
        // The reads activated this credential and retired the saved one: Cloud keeps the one that works, for reset to revoke.
        if (connected) {
          yield* publish(saving).pipe(Effect.ignoreCause({ log: true, message: "Refused founder's working credential not saved" }));
          return true;
        }
        const release = yield* releaseRefusedClaim(token.organizationId, input.machineId, verify.encryptedPairingSecret, input.token);
        // A racing publication saved Cloud's connection since: the slots Cloud fills through it are Cloud's.
        if (release === "connected" && isFreshCluster(cluster, input.machineId, token.claimedPublicKey, true)) {
          yield* publish(saving);
          return false;
        }
        // A released attempt leaves the `cloud` slot as the CLI set it: Cloud never saved its key, and the CLI may use it.
        return true;
      })).pipe(
        withClusterBudget(SESSION_CLOSE_CLUSTER_MS),
        // Once a founder's reads may have activated its credential, a cancelled request still saves it; the connect, reads
        // and close keep their own deadlines.
        (verifying) => verify.founding ? Effect.uninterruptible(verifying) : verifying,
      );
    }), (verify) => verify?.turn === undefined ? Effect.void
      : endPublicationTurn(token.organizationId, verify.turn).pipe(Effect.ignoreCause({ log: true, message: "Founder publication turn not ended" })));
    if (refused) return yield* notFresh();
    yield* sendInngestEvent(observePushTargetRequested.create({})).pipe(
      Effect.catch((error) => Effect.logWarning("Push target request failed; the 5-minute sweep sets it.", error)),
    );
    return { machineId: input.machineId };
  },
);

export const completeMachineEnrollment = Effect.fn(
  "MachineEnrollment.completeMachineEnrollment",
)(
  function* (input: EnrollmentCallback & { token: string }) {
    if ("stage" in input) {
      return input.stage === "release" ? yield* releaseFoundingClaim(input) : yield* publishMachineEnrollment(input);
    }
    const { recoveryBackup } = input;
    if (recoveryBackup !== undefined && (input.sealing?.kind !== "held" || input.sealing.publicKey !== recoveryBackup.publicKey)) {
      return yield* new Validation({ message: "The recovery backup is not of the Sealing Key this Server holds." });
    }
    const parsed = Schema.decodeUnknownOption(rustMachineIdSchema)(input.machineId);
    if (Option.isNone(parsed)) {
      return yield* new Validation({
        message: "MachineId must be a 32-hex UUID.",
      });
    }
    const machineId = parsed.value;
    const token = yield* requireTokenClaimedBy(input.token, machineId);
    const loaded = yield* loadPairingRow(token.organizationId);
    const row = loaded[0];
    if (!row) return yield* refuse("attempt_replaced");
    if (row.removalStartedAt !== null) return yield* refuse("removal_pending");
    const pairing = { secret: yield* decryptPairingSecret(row.encryptedPairingSecret) };
    if (!credentialsMatch(pairing.secret, input.pairingCredential)) return yield* refuse("attempt_replaced");
    yield* requireEnrollmentMachine(token.organizationId, row, pairing.secret, machineId, token.claimedPublicKey);
    const { drizzle } = yield* Database;
    const [candidate] = yield* drizzle.select().from(organizationMachine).where(and(
      eq(organizationMachine.organizationId, token.organizationId),
      eq(organizationMachine.machineId, machineId),
      eq(organizationMachine.clusterKey, hashEnrollmentToken(pairing.secret)),
    )).limit(1);
    if (!candidate) {
      return yield* refuse("not_connected");
    }
    // Shared negotiation verifies a founder's machine_id before this transaction can make it ready, bounded so the Server
    // hears why. A joiner's publication already dialed it on this connection, expecting the pairing's Sealing Key.
    if (row.founderClaimMachineId === machineId) yield* Effect.scoped(Effect.gen(function* () {
      const opened = yield* (yield* OrganizationRuntime).open(token.organizationId, { only: machineId });
      if (opened.status === "unreachable" && opened.error?.cause instanceof RpcError && unlessAnswered(opened.error) === opened.error) {
        return yield* refusedConnection(opened.error);
      }
      if (opened.status !== "connected") return yield* cantReachServer(opened);
      if (isFounding(row, machineId)
        && !isFreshCluster(yield* readCluster(opened.connected).pipe(withClusterBudget(FRESHNESS_CLUSTER_MS)), machineId, token.claimedPublicKey, true)) {
        // A racing completion may have committed this founder since `row` was read; its Cluster may grow from then on.
        // Otherwise Cloud keeps its connection, for resetting the attempt to revoke.
        const [current] = yield* loadPairingRow(token.organizationId);
        const committed = current !== undefined && current.founderMachineId === machineId && current.removalStartedAt === null
          && isDeepStrictEqual(current.encryptedPairingSecret, row.encryptedPairingSecret);
        if (!committed) return yield* notFresh();
      }
    })).pipe(
      Effect.catchIf((error) => error instanceof ClusterOutOfTime, (error) => Effect.fail(cantReachServer(error))),
      withClusterBudget(SERVER_REACH_TIMEOUT_MS),
    );

    const database = yield* Database;
    if (row.founderClaimMachineId !== machineId) {
      yield* database.transaction(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        const [current] = yield* drizzle.select(organizationPairingProjection).from(schemaOrganizationPairing)
          .where(eq(schemaOrganizationPairing.organizationId, token.organizationId)).for("update");
        if (!current || current.removalStartedAt !== null || !credentialsMatch(yield* decryptPairingSecret(current.encryptedPairingSecret), pairing.secret)) {
          return yield* refuse("attempt_replaced");
        }
        yield* requireEnrollmentMachine(token.organizationId, current, pairing.secret, machineId, token.claimedPublicKey);
        yield* recordSealing(token.organizationId, hashEnrollmentToken(pairing.secret), machineId, input.sealing);
      }));
      yield* recordJoined(input.token, machineId, { founder: false });
      return { machineId };
    }
    // Past this, `machineId` is the founder (a retried completion may have founded it already).
    const recoveryBackupDigest = yield* database.transaction(Effect.gen(function* () {
      const founded = yield* commitFounder(token.organizationId, machineId, row.encryptedPairingSecret);
      const claim = yield* requireTokenClaimedBy(input.token, machineId);
      if (founded) yield* keepOrAbandonOrganizationKey(token.organizationId, claim.createdByUserId, input);
      yield* recordSealing(token.organizationId, hashEnrollmentToken(pairing.secret), machineId, input.sealing);
      if (recoveryBackup === undefined) return undefined;
      return yield* recordFirstRecoveryBackup(token.organizationId, recoveryBackup.publicKey, recoveryBackup.backup).pipe(
        Effect.catchTag("Conflict", () => Effect.fail(refuse("sealing_key_changed"))),
      );
    }));
    // A Cluster Domain that survived teardown points at the founder once the sync reads the runtime frame;
    // completion never sees the founder's IP, and the hourly sync covers a lost event.
    yield* requestClusterDomainSync(token.organizationId);
    yield* recordJoined(input.token, machineId, { founder: true });
    return { machineId, recoveryBackupDigest };
  },
);

/**
 * Keeps the first Sealing public key a Machine of this pairing generation reports. A later different key is an
 * error to surface, never a replacement. A key another Organization records refuses the completion.
 */
const recordSealing = Effect.fn("MachineEnrollment.recordSealing")(function* (
  organizationId: string, clusterKey: string, machineId: MachineId, sealing: EnrollmentCallbackSealing | undefined,
) {
  if (sealing === undefined) return;
  const annotations = { organizationId, machineId };
  if (sealing.kind === "needs_access") {
    yield* Effect.logWarning("A Server joined without its Cluster's Sealing Key.").pipe(Effect.annotateLogs(annotations));
    return yield* sendInngestEvent(sealingKeyEnsureRequested.create({ organizationId })).pipe(
      Effect.catch((error) => Effect.logWarning("Sealing Key backfill request failed; enrollment continues.", error)),
    );
  }
  yield* recordReportedSealingPublicKey(organizationId, clusterKey, sealing.publicKey, machineId).pipe(
    Effect.annotateLogs(annotations),
    Effect.catchTag("SealingKeyHeldElsewhere", () => Effect.fail(refuse("other_organization"))),
  );
});

/**
 * Before a founder commits with a key other than the Organization's, that key must be one no Server outside the Cluster
 * can be given, or the one its command abandoned. An abandoned key and its copies go only now, with the new key and its
 * backup in hand, in the transaction that commits the founder.
 */
const keepOrAbandonOrganizationKey = Effect.fn("MachineEnrollment.keepOrAbandonOrganizationKey")(function* (
  organizationId: string, tokenCreator: string,
  input: {
    readonly sealing?: EnrollmentCallbackSealing | undefined;
    readonly recoveryBackup?: unknown;
    readonly abandonsSealingKey?: string | undefined;
  },
) {
  const organizationKey = yield* lockOrganizationSealingKey(organizationId);
  const held = input.sealing?.kind === "held" ? input.sealing.publicKey : undefined;
  if (input.abandonsSealingKey !== undefined) {
    yield* requireAbandonable(organizationId, { publicKey: input.abandonsSealingKey, by: tokenCreator }, organizationKey);
    if (held === undefined || held === input.abandonsSealingKey || input.recoveryBackup === undefined) {
      return yield* refuse("sealing_key_changed");
    }
    yield* forgetOrganizationSealingKey(organizationId, input.abandonsSealingKey);
    yield* forgetRecoveryCopies(organizationId, input.abandonsSealingKey);
    return yield* Effect.logInfo("A founder gave up its Organization's Sealing Key for a new one.")
      .pipe(Effect.annotateLogs({ organizationId, forgotten: input.abandonsSealingKey, founded: held }));
  }
  if (held !== undefined && organizationKey !== undefined && held !== organizationKey.publicKey
    && (yield* recoverable(organizationId, organizationKey))) {
    return yield* refuse("sealing_key_changed");
  }
});

/**
 * Makes `machineId` the Organization's founder, once, while the founding attempt it confirms is still current. Whether
 * this call committed it.
 */
const commitFounder = Effect.fn("MachineEnrollment.commitFounder")(function* (
  organizationId: string, machineId: MachineId, encryptedPairingSecret: EncryptedSecretValue,
) {
  const { drizzle } = yield* Database;
  const [pairing] = yield* drizzle.select({
    encryptedPairingSecret: schemaOrganizationPairing.encryptedPairingSecret,
    founderMachineId: schemaOrganizationPairing.founderMachineId,
    removalStartedAt: schemaOrganizationPairing.removalStartedAt,
  }).from(schemaOrganizationPairing).where(eq(schemaOrganizationPairing.organizationId, organizationId)).for("update").limit(1);
  if (!pairing || pairing.removalStartedAt !== null || !isDeepStrictEqual(pairing.encryptedPairingSecret, encryptedPairingSecret)) {
    return yield* refuse("attempt_replaced");
  }
  if (pairing.founderMachineId !== null && pairing.founderMachineId !== machineId) {
    return yield* refuse("founded_elsewhere");
  }
  if (pairing.founderMachineId !== null) return false;
  yield* drizzle.update(schemaOrganizationPairing).set({ founderMachineId: machineId, updatedAt: sql`now()` })
    .where(eq(schemaOrganizationPairing.organizationId, organizationId));
  return true;
});

/** A reset gives up only a founding that never finished; one that finished says how to start over instead. */
const foundingFinished = () => new Conflict({
  message: "Your Organization's first server already finished joining, so there's no founding to reset. "
    + "To start over, stop or delete your servers, then forget them under Danger on the Organization page, or run ployz server forget.",
  userFacing: true,
});

const resetPendingEnrollment = Effect.fn("MachineEnrollment.resetPendingState")(
  function* (organizationId: string) {
    const [pairing] = yield* loadPairingRow(organizationId);
    if (pairing?.founderMachineId !== null && pairing?.founderMachineId !== undefined) {
      return yield* foundingFinished();
    }
    const revoked = yield* revokeOrganizationPairing(organizationId, { releaseClaim: true });
    if (revoked.confirmed) return { reset: true as const };
    const refused = "refused" in revoked ? revoked.refused : null;
    if (refused === "kept") {
      return yield* foundingFinished();
    }
    return yield* new Conflict({
      message: refused === "unconfirmable"
        ? "An earlier server may still hold Cloud's pairing. Use Forget Servers."
        : "Cloud access is disabled, but Cloud couldn't reach the first server to confirm. Try again, or use Forget Servers.",
      userFacing: true,
    });
  },
);

/** Whether the Organization's first Server has founded its Cluster: the pairing names its founder. */
export const readClusterFounded = Effect.fn("MachineEnrollment.readFounded")(
  function* (actor: Actor, input: { readonly organizationSlug: string }) {
    const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
    const { drizzle } = yield* Database;
    const [pairing] = yield* drizzle.select({ founderMachineId: schemaOrganizationPairing.founderMachineId })
      .from(schemaOrganizationPairing).where(eq(schemaOrganizationPairing.organizationId, organization.id));
    return { founded: pairing !== undefined && pairing.founderMachineId !== null };
  },
);
