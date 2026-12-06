import "@tanstack/react-start/server-only";
import type { ConfigCommand, EnvironmentRef, FailoverChoice, FailoverTermsQuery, MachineId, RestoreStaged, Signed } from "@ployz/sdk";
import { Effect, Option, Schedule } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { callStore, readStore } from "#/modules/config-store/config-store.server";
import { cloudStore, deployDialOf, storeTry } from "#/modules/config-store/store-sdk.server";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { dockerVolumeName } from "#/modules/runtime/naming";
import type { PloyzSdkError, PloyzSession } from "#/modules/runtime/ployz.server";
import { readClusterSealing } from "#/modules/sealing/cluster-sealing.server";
import { AppConfig } from "#/server/config.server";
import { NotFound, Validation } from "#/server/public-error";
import type { EnvironmentPlaces, FailoverChoices, VolumeSnapshots } from "./volumes";

/** The verify lab's canned Servers, which `.verify/run/volumes-scenario` sets the states of. Production builds drop it. */
const verifying = Effect.gen(function* () {
  if (!import.meta.env.DEV || !(yield* AppConfig).verify.runtime) return null;
  const fixture = yield* Effect.promise(() => import("./volumes.verify-fixture"));
  const cluster = (organizationId: string) => readClusterSealing(organizationId).pipe(
    Effect.flatMap((sealing) => sealing.state === "ready" ? Effect.succeed(sealing.publicKey) : Effect.fail(refuse("Couldn't read your cluster."))));
  return { fixture, scenario: fixture.verifyScenario(), cluster };
});

const refuse = (message: string) => new Validation({ message, userFacing: true });

const connected = Effect.fn("Volumes.session")(function* (organizationId: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  return opened.status === "connected" ? opened.connected : null;
});

const withSession = <A, R>(organizationId: string, work: (session: PloyzSession) => Effect.Effect<A, PloyzSdkError, R>) =>
  Effect.gen(function* () {
    const session = yield* connected(organizationId);
    if (session === null) return yield* refuse(SERVERS_UNANSWERED_MESSAGE);
    return yield* work(session).pipe(Effect.mapError((error) => refuse(refusalWords(error))));
  }).pipe(Effect.scoped);

/** The deployed Managed volumes of `environment`, each with its Docker name. */
const managedVolumes = Effect.fn("Volumes.managed")(function* (organizationId: string, environment: EnvironmentRef) {
  const { environment: summary, volumes } = yield* readStore(organizationId, { query: "volumes", environment });
  const { namespaces } = yield* readStore(organizationId, { query: "namespaces" });
  const owned = namespaces.find((entry) => entry.project === summary.project && entry.environment === summary.name);
  if (owned === undefined) return { namespace: null, volumes: [] };
  return {
    namespace: owned.namespace,
    volumes: volumes
      .filter((volume) => volume.deployed && volume.storage.kind === "provisioned")
      .map((volume) => {
        // A moved Volume's places name the Server it was handed to from the old Volume's Baton.
        const from = volume.restore?.moved ? volumes.find((other) => other.name === volume.restore?.from) : undefined;
        return { id: volume.id, name: volume.name, dockerVolume: dockerVolumeName(owned.namespace, volume.id),
          movedFrom: from === undefined ? null : dockerVolumeName(owned.namespace, from.id),
          services: volume.mounts.map((mount) => mount.service) };
      }),
  };
});

const volumeNamed = Effect.fn("Volumes.named")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string) {
  const found = (yield* managedVolumes(organizationId, environment)).volumes.find((volume) => volume.id === volumeId);
  if (found === undefined) return yield* new NotFound({ message: "That volume isn't deployed as a Managed volume.", userFacing: true });
  return found;
});

/** Where each deployed Managed volume of `environment` lives, read from its Servers. */
export const readEnvironmentPlaces = Effect.fn("Volumes.places")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const { namespace, volumes } = yield* managedVolumes(organization.id, input.environment);
  const verify = yield* verifying;
  if (verify !== null) {
    return { kind: "read", namespace, places: Object.fromEntries(volumes.map((volume) => [volume.id, verify.fixture.verifyPlaces(verify.scenario)])) } satisfies EnvironmentPlaces;
  }
  if (volumes.length === 0) return { kind: "read", namespace, places: {} } satisfies EnvironmentPlaces;
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies EnvironmentPlaces;
  return yield* session.volumePlaces(volumes.map((volume) => volume.movedFrom === null
    ? { name: volume.name, docker_volume: volume.dockerVolume }
    : { name: volume.name, docker_volume: volume.dockerVolume, moved_from: volume.movedFrom })).pipe(
    Effect.map((places): EnvironmentPlaces => ({
      kind: "read",
      namespace,
      places: Object.fromEntries(volumes.flatMap((volume, index) => places[index] === undefined ? [] : [[volume.id, places[index]]])),
    })),
    Effect.catch((error) => Effect.succeed<EnvironmentPlaces>({ kind: "unread", message: refusalWords(error) })),
  );
}, Effect.scoped);

/** `volumeId`'s snapshots, from `server`, the Server that writes it. */
export const readSnapshots = Effect.fn("Volumes.snapshots")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  const verify = yield* verifying;
  if (verify !== null) return { kind: "read", snapshots: verify.fixture.verifySnapshots(Date.now()) } satisfies VolumeSnapshots;
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies VolumeSnapshots;
  return yield* session.listSnapshots(input.server, volume.dockerVolume).pipe(
    Effect.map((listed): VolumeSnapshots => ({ kind: "read", snapshots: listed.snapshots })),
    Effect.catch((error) => Effect.succeed<VolumeSnapshots>({ kind: "unread", message: refusalWords(error) })),
  );
}, Effect.scoped);

/** The Servers whose Mirror of `volumeId` could start its Service past a Server that isn't answering, newest point first. */
export const readFailoverChoices = Effect.fn("Volumes.failoverChoices")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  const verify = yield* verifying;
  if (verify !== null) return { kind: "read", choices: verify.fixture.verifyFailoverChoices(verify.scenario, volume.dockerVolume) } satisfies FailoverChoices;
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies FailoverChoices;
  const query = volume.movedFrom === null
    ? { name: volume.name, docker_volume: volume.dockerVolume }
    : { name: volume.name, docker_volume: volume.dockerVolume, moved_from: volume.movedFrom };
  return yield* session.failoverChoices(query).pipe(
    Effect.map((choices): FailoverChoices => ({ kind: "read", choices })),
    Effect.catch((error) => Effect.succeed<FailoverChoices>({ kind: "unread", message: refusalWords(error) })),
  );
}, Effect.scoped);

/** JSON text the browser sends; only the shape is assumed, and the Store, the SDK and the Server check all of it. */
const parsed = <T>(text: string) => Effect.try({
  // SAFETY: see above; nothing here acts on it before they do.
  try: () => JSON.parse(text) as T,
  catch: () => refuse("That request didn't read. Try again."),
});

/**
 * The terms a person signs to start `service` on the Mirror they chose, landing in the Volume a restore `staged` for
 * it. The Engine reads them from the Store and the Servers, origin and any move in flight included.
 */
export const readFailoverTerms = Effect.fn("Volumes.failoverTerms")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly service: string; readonly choice: string; readonly staged: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  yield* volumeNamed(organization.id, input.environment, input.volumeId);
  const query: FailoverTermsQuery = {
    environment: input.environment, service: input.service,
    choice: yield* parsed<FailoverChoice>(input.choice), staged: yield* parsed<RestoreStaged>(input.staged),
  };
  const verify = yield* verifying;
  if (verify !== null) return verify.fixture.verifyFailoverTerms(query, yield* verify.cluster(organization.id));
  const { connections, expect } = yield* deployDialOf(organization.id);
  if (connections.length === 0) return yield* refuse(SERVERS_UNANSWERED_MESSAGE);
  const store = yield* cloudStore;
  return yield* storeTry(() => store.failoverTerms(organization.id, query, connections, expect)).pipe(
    Effect.catch((refusal) => Effect.fail(refuse(refusal.message))));
});

/**
 * The terms a person signs to start `volumeId`'s Service again on `server`, the Server that handed it to one that went
 * silent, read from that Server's own record. They name every Volume the Service gave: each Volume it mounts, by the
 * name it has on `server`.
 */
export const readStartAnywayTerms = Effect.fn("Volumes.startAnywayTerms")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: MachineId },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const { volumes } = yield* managedVolumes(organization.id, input.environment);
  const volume = volumes.find((candidate) => candidate.id === input.volumeId);
  if (volume === undefined) return yield* new NotFound({ message: "That volume isn't deployed as a Managed volume.", userFacing: true });
  const given = volumes.filter((other) => other.services.some((service) => volume.services.includes(service)))
    .map((other) => other.movedFrom ?? other.dockerVolume);
  const verify = yield* verifying;
  if (verify !== null) return verify.fixture.verifyStartAnywayTerms(input.server, given, yield* verify.cluster(organization.id));
  return yield* withSession(organization.id, (session) => session.startAnywayTerms(input.server, given));
});

/** Hand a person's signed confirmation to the Server it names as its target, which takes the Service past the one that isn't answering. */
export const confirmStart = Effect.fn("Volumes.confirmStart")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const step = yield* parsed<Signed>(input.approval);
  if ((yield* verifying) !== null) return { number: 0 };
  return yield* withSession(organization.id, (session) => session.confirmStart(step));
});

/**
 * Record a confirmation its target took, so the next Deploy starts the Service there: a failover on the Volumes it
 * landed, Start anyway back on the Volumes the move left, pinned to that Server. Recording Start anyway again is a no-op.
 */
export const recordStart = Effect.fn("Volumes.recordStart")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly approval: string; readonly failover: boolean },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const step = yield* parsed<Signed>(input.approval);
  const command: ConfigCommand = { command: input.failover ? "record_failover" : "record_start_anyway", environment: input.environment, step };
  const written = yield* callStore(organization.id, null, { operation: "write", command });
  if (!written.ok) return yield* refuse(written.refusal.message);
  return { written: written.value.written };
});

/**
 * Retire an old copy on the Server a confirmation went past: what runs there on its Service's Volumes stops, and they
 * stay read-only. The Server acts only on the person's passkey `approval` of exactly that Baton. Cloud only carries it.
 */
export const retireOldCopy = Effect.fn("Volumes.retire")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const step = yield* parsed<Signed>(input.approval);
  if ((yield* verifying) !== null) return { number: 0 };
  return yield* withSession(organization.id, (session) => session.retire(step));
});

/** Start a Mirror of `volumeId` on `to`. It runs at once, outside any Deploy. */
export const addMirror = Effect.fn("Volumes.addMirror")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly to: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  if ((yield* verifying) !== null) return { slot: "verify" };
  return yield* withSession(organization.id, (session) => session.addMirror({ name: volume.name, docker_volume: volume.dockerVolume }, input.to));
});

/**
 * Stop the Mirror of `volumeId` on `server`; its copy goes to that Server's Trash. Removing a Mirror lowers the Volume's
 * protection, so the Server acts only on the person's passkey `approval` of exactly that Mirror. Cloud only carries it.
 */
export const removeMirror = Effect.fn("Volumes.removeMirror")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string; readonly approval: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:delete-copy");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  const approval = yield* Effect.try({
    // SAFETY: only the shape is assumed; the SDK and the Server parse the approval in full and refuse one that doesn't check out.
    try: () => JSON.parse(input.approval) as Signed,
    catch: () => refuse("That approval didn't read. Try again."),
  });
  if ((yield* verifying) !== null) return { released: true };
  return yield* withSession(organization.id, (session) =>
    session.removeMirror({ name: volume.name, docker_volume: volume.dockerVolume }, input.server, approval));
});

/** Take a Manual snapshot of `volumeId` on `server`. A resend with the same `request` answers the same snapshot. */
export const takeSnapshot = Effect.fn("Volumes.takeSnapshot")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string; readonly request: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  if ((yield* verifying) !== null) return { snapshot: `manual-${input.request}`, guid: "verify" };
  return yield* withSession(organization.id, (session) => session.snapshotVolume(input.server, volume.dockerVolume, input.request));
});

/** A restore as Cloud carries it: the person's signed Restore step, as JSON text, for the Server that holds the snapshot. */
type SignedRestore = {
  readonly environment: EnvironmentRef;
  readonly server: string;
  readonly seed: { readonly name: string; readonly into: string; readonly guid: string };
  readonly approval: string;
};

/** How long a restore's request resends its step: a clone on the same Server lands within a second or two. */
const RESTORE_LANDS_WITHIN = "10 seconds";

/** One send of a restore's SeedCopy to `server`: "landed" once the copy is whole, "copying" while it runs. */
export const sendRestoreStep = Effect.fn("Volumes.sendRestoreStep")(function* (organizationId: string, restore: SignedRestore) {
  if ((yield* verifying) !== null) return "landed" as const;
  const step = yield* Effect.try({
    // SAFETY: only the shape is assumed; the SDK and the Server parse the step in full and refuse one that doesn't check out.
    try: () => JSON.parse(restore.approval) as Signed,
    catch: () => refuse("That approval didn't read. Try again."),
  });
  const seeded = yield* withSession(organizationId, (session) =>
    session.volumeSwitch(restore.server, { command: "seed_copy", payload: { seed: restore.seed, step } }));
  if (seeded.copy === null) return yield* refuse("The Server no longer holds this restore's copy. Discard the restored volume, then restore again.");
  return seeded.copy.kind === "root" ? "landed" as const : "copying" as const;
});

/** Record a landed restore's step in the Config Store, as Cloud, so a Deploy can start on the new Volume. */
export const recordRestore = Effect.fn("Volumes.recordRestore")(function* (organizationId: string, restore: SignedRestore) {
  // SAFETY: sendRestoreStep parsed it; the Store opens the step in full and refuses one that doesn't check out.
  const step = JSON.parse(restore.approval) as Signed;
  const command: ConfigCommand = { command: "record_restore", environment: restore.environment, step };
  const written = yield* callStore(organizationId, null, { operation: "write", command });
  if (!written.ok) return yield* refuse(written.refusal.message);
});

/**
 * Run a staged restore: the person's passkey `approval` of exactly that copy goes to `server`, the Server that holds the
 * snapshot, and the same step is resent until a send finds the clone whole, then the step is recorded so a Deploy can
 * start on the new Volume. A clone still running past the bound, or a request that dies, leaves the restore pending for
 * the Volume's Restore to finish. Cloud checks both names are this Environment's.
 */
export const runRestore = Effect.fn("Volumes.runRestore")(function* (
  actor: Actor,
  input: {
    readonly organizationSlug: string;
    readonly environment: EnvironmentRef;
    readonly server: MachineId;
    readonly seed: { readonly name: string; readonly into: string; readonly guid: string };
    readonly approval: string;
  },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const { namespace } = yield* managedVolumes(organization.id, input.environment);
  if (namespace === null || ![input.seed.name, input.seed.into].every((name) => name.startsWith(`${namespace}_vol-`))) {
    return yield* refuse("That restore isn't this environment's.");
  }
  const restore: SignedRestore = { environment: input.environment, server: input.server, seed: input.seed, approval: input.approval };
  const landed = yield* sendRestoreStep(organization.id, restore).pipe(
    Effect.repeat({ schedule: Schedule.spaced("1 second"), while: (copy) => copy === "copying" }),
    Effect.timeoutOption(RESTORE_LANDS_WITHIN),
  );
  if (Option.isNone(landed)) return { copy: "copying" as const };
  yield* recordRestore(organization.id, restore);
  return { copy: "landed" as const };
});
