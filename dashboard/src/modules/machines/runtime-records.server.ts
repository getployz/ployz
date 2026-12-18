import "@tanstack/react-start/server-only";
import { Effect, Logger } from "effect";
import { clusterDomainSyncHook } from "#/modules/cluster-domain/sync-request.server";
import { InngestClient } from "#/modules/inngest/client";
import { recordDepartedServers } from "#/modules/machines/departed-servers.server";
import { recordMachineNames } from "#/modules/machines/machine-names.server";
import { syncServerOfflineNotifications } from "#/modules/machines/server-offline-notifications.server";
import { requestSealingKeyEnsure } from "#/modules/sealing/sealing-ensure.server";
import { recordMachineAddresses } from "#/modules/runtime/connections.server";
import { makeOrganizationRuntimeLive, type RuntimeRecord } from "#/modules/runtime/organization-runtime.server";
import { syncVolumeSpaceNotifications } from "#/modules/volumes/volume-space-notifications.server";
import { Database } from "#/server/database.server";
import { redactedLoggers } from "#/server/log-redaction";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

const SEALING_ENSURE_TIMEOUT = "10 seconds";

export const runtimeRecords = Effect.gen(function* () {
  const database = yield* Database;
  const inngest = yield* InngestClient;
  const encryption = yield* SecretEncryption;
  const names: RuntimeRecord = {
    write: (organizationId, generation, rows) => recordMachineNames(organizationId, generation, rows).pipe(
      Effect.as("settled" as const),
      Effect.provideService(Database, database),
    ),
  };
  const sealing: RuntimeRecord = {
    write: (organizationId, generation, rows) => requestSealingKeyEnsure(organizationId, generation, rows).pipe(
      // The recorder writes uninterruptibly for its SQL; a stalled send must not hold the Organization's writer.
      Effect.timeoutOrElse({
        duration: SEALING_ENSURE_TIMEOUT,
        orElse: () => Effect.fail(new Error("Asking for the Sealing Key ensure timed out")),
      }),
      Effect.interruptible,
      // An ensure that failed, in its key read or its send, is asked again after the recorder's wait, not on every change.
      Effect.catch((error) => Effect.logWarning("Sealing Key ensure not asked", error).pipe(Effect.as("asked" as const))),
      Effect.provideService(Database, database),
      Effect.provideService(InngestClient, inngest),
    ),
  };
  const departed: RuntimeRecord = {
    write: (organizationId, generation, rows) => recordDepartedServers(organizationId, generation, rows).pipe(
      Effect.provideService(Database, database),
      Effect.provideService(SecretEncryption, encryption),
      Effect.provideService(InngestClient, inngest),
    ),
  };
  const addresses: RuntimeRecord = {
    write: (organizationId, generation, rows) => Effect.sync(() => recordMachineAddresses(organizationId, generation, rows)).pipe(Effect.as("settled" as const)),
  };
  const serverOffline: RuntimeRecord = {
    kinds: ["machine"],
    write: (organizationId, generation, rows) => syncServerOfflineNotifications(organizationId, rows, { generation }).pipe(
      Effect.as("settled" as const),
      Effect.provideService(Database, database),
      Effect.provideService(InngestClient, inngest),
    ),
  };
  const volumeSpace: RuntimeRecord = {
    kinds: ["volume"],
    write: (organizationId, generation, rows) => rows.volumes === undefined
      ? Effect.succeed("settled" as const)
      : syncVolumeSpaceNotifications(organizationId, {
          volumes: rows.volumes,
          incomplete: rows.incomplete,
        }, { generation }).pipe(
          Effect.as("settled" as const),
          Effect.provideService(Database, database),
          Effect.provideService(InngestClient, inngest),
        ),
  };
  const hook = clusterDomainSyncHook((request) => Effect.runFork(request.pipe(
    Effect.provideService(InngestClient, inngest),
    Effect.provideService(Logger.CurrentLoggers, redactedLoggers),
  )));
  return { records: [names, sealing, departed, addresses, serverOffline, volumeSpace], hook };
});

/** The Organization Runtime, recording what Machines keeps of the Machine rows its folds hold. */
export const OrganizationRuntimeLive = makeOrganizationRuntimeLive(runtimeRecords);
