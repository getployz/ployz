import "@tanstack/react-start/server-only";
import type { CopyObservation, OwnedNamespace } from "@ployz/sdk";
import { Effect, Option } from "effect";
import { owners as allOwners, ownerOf } from "#/modules/config-store/store-lookup.server";
import { type MirrorSyncAnswer, syncMirrors } from "#/modules/volume-copies/mirror-sync/mirror-sync.server";
import { clusterRead, type ConnectedRuntimeClient, OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { placementRefusalIn } from "#/modules/volume-placement/volume-placement.gates.server";
import { type EnvironmentVolume, ownedVolumes } from "#/modules/volume-placement/volume-placement.deploy.server";

const NO_COPIES: CopyObservation["copies"] = [];

/** The copies a session's Servers hold. The session's own read, unless a test provides another. */
export type SessionCopies = (session: ConnectedRuntimeClient) => Effect.Effect<CopyObservation["copies"], unknown>;
const sessionCopies: SessionCopies = (session) => session.observeCopies().pipe(Effect.map((observed) => observed.copies));

/**
 * The copies the Cluster's Servers hold and why the organization can't stage a placement now, both read over one
 * session. A Cluster with no copies to sync is never asked for a frame. The connect, the copies, the frame and the
 * close share 5 seconds of Cluster time; copies that don't come within it refresh nothing, and a frame that doesn't
 * refuses as unanswered.
 */
const lookAtCluster = Effect.fn("MirrorSync.lookAtCluster")(function* (organizationId: string, observe: SessionCopies) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId).pipe(
    Effect.catch((error) => Effect.succeed({ status: "unreachable" as const, error })),
  );
  // An unpaired Cluster has no Servers to ask, so it holds no copies to sync.
  if (session.status === "no_connection") return { copies: NO_COPIES, refusal: null };
  if (session.status === "unreachable") {
    yield* Effect.logWarning("Mirror refresh could not observe the copies.", { organizationId, error: session.error });
    return { copies: NO_COPIES, refusal: null };
  }
  const copies = yield* observe(session.connected).pipe(
    clusterRead,
    Effect.catch((error) => Effect.logWarning("Mirror refresh could not observe the copies.", { organizationId, error }).pipe(Effect.as(NO_COPIES))),
  );
  if (copies.length === 0) return { copies, refusal: null };
  const frame = yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS).pipe(
    clusterRead,
    Effect.catch(() => Effect.succeed(null)),
  );
  return { copies, refusal: placementRefusalIn(frame) };
}, Effect.scoped, withClusterBudget(5_000));

/** A Volume a sync has something to say about: one with a slot anywhere, or with two primaries to settle. */
const syncs = (held: CopyObservation["copies"]) =>
  held.some((copy) => copy.role === "slot") || held.filter((copy) => copy.role === "writer").length > 1;

/**
 * Refresh every mirror in the organization (or one Environment): one mirror sync for each Volume with a slot or with
 * two primaries. Every sync logs what it did; a Volume whose sync could not run logs why.
 */
export const refreshMirrors = Effect.fn("MirrorSync.refreshMirrors")(function* (
  organizationId: string, onlyEnvironmentId: string | null, observe: SessionCopies = sessionCopies,
) {
  const volumesOf = (owned: OwnedNamespace) => ownedVolumes(organizationId, owned).pipe(
    // In the organization-wide pass, an Environment the Store can't read keeps its mirrors as they are; it stops no
    // other Environment's refresh. A Deploy's own Environment still fails its Deploy.
    Effect.catchTag("StoreRefused", (refused) => onlyEnvironmentId !== null ? Effect.fail(refused) : Effect.logWarning(
      "Mirror refresh skipped an Environment the Store can't read.",
      { organizationId, project: owned.project, environment: owned.environment, reason: refused.message },
    ).pipe(Effect.as([]))),
  );
  let held: ReadonlyArray<EnvironmentVolume> | null = null;
  let deployed: OwnedNamespace | null = null;
  // An organization or a Deploy's Environment that holds no Volume has no mirror to refresh, so the Cluster is never asked.
  if (onlyEnvironmentId === null) {
    held = (yield* Effect.forEach(yield* allOwners(organizationId), volumesOf)).flat();
    if (held.length === 0) return [];
  } else {
    deployed = yield* ownerOf(organizationId, onlyEnvironmentId);
    if (deployed === null) return [];
    const volumes = yield* ownedVolumes(organizationId, deployed).pipe(Effect.option);
    if (Option.isSome(volumes) && volumes.value.length === 0) return [];
  }
  const { copies, refusal } = yield* lookAtCluster(organizationId, observe);
  if (copies.length === 0) return [];
  if (refusal !== null) {
    yield* Effect.logInfo("Mirror refresh skipped.", { organizationId, reason: refusal.message });
    return [];
  }
  held ??= deployed === null ? [] : yield* volumesOf(deployed);
  const answers = yield* Effect.forEach(held.filter((volume) => syncs(copies.filter((copy) => copy.name === volume.dockerVolume))), (volume) =>
    syncMirrors(organizationId, volume).pipe(
      Effect.catch((error) => Effect.logWarning(`could not sync ${volume.name}`, { organizationId, volumeId: volume.volumeId, error }).pipe(Effect.as(null))),
    ), { concurrency: "unbounded" });
  return answers.filter((answer): answer is MirrorSyncAnswer => answer !== null);
});
